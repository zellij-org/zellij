use crate::styled_snapshot::{eight_bit_styling, render_plugin_output};
use insta::assert_snapshot;
use zellij_utils::data::{Style, Styling};

const CUSTOM_COLOR_MARK: usize = 1 << 30;

fn bytes_of(text: &str) -> String {
    text.as_bytes()
        .iter()
        .map(|byte| byte.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn payload(flags: &str, levels: &[Vec<usize>], text: &str) -> String {
    let mut encoded_levels = String::new();
    for level in levels {
        let entries: Vec<String> = level.iter().map(|index| index.to_string()).collect();
        encoded_levels.push_str(&entries.join(","));
        encoded_levels.push('$');
    }
    format!("{}{}{}", flags, encoded_levels, bytes_of(text))
}

fn level(at: usize, indices: &[usize]) -> Vec<Vec<usize>> {
    let mut levels = vec![vec![]; at + 1];
    levels[at] = indices.to_vec();
    levels
}

fn component(name: &str, coordinates: Option<&str>, payload: String) -> String {
    match coordinates {
        Some(coordinates) => format!("\u{1b}Pz{};{};{}\u{1b}\\", name, coordinates, payload),
        None => format!("\u{1b}Pz{};{}\u{1b}\\", name, payload),
    }
}

fn styles() -> Vec<(&'static str, Style)> {
    let rgb = Style::default();
    let eight_bit = Style {
        colors: eight_bit_styling(Styling::default()),
        ..Style::default()
    };
    vec![("rgb", rgb), ("eight_bit", eight_bit)]
}

fn render_cases(cases: &[(&str, String)], columns: usize, simplified_ui: bool) -> String {
    let mut output = String::new();
    for (style_name, style) in styles() {
        for (case_name, bytes) in cases {
            output.push_str(&format!("== {} / {}\n", style_name, case_name));
            output.push_str(&render_plugin_output(
                bytes,
                1,
                columns,
                style,
                simplified_ui,
            ));
            output.push('\n');
        }
    }
    output
}

fn text_cases() -> Vec<(&'static str, String)> {
    let word = "abcdef";
    let rgb_level = {
        let mut levels = vec![vec![]; 10];
        levels[9] = vec![CUSTOM_COLOR_MARK + (0x12 << 16 | 0x34 << 8 | 0x56), 1, 2];
        levels
    };
    let mixed = {
        let mut levels = vec![vec![]; 9];
        levels[0] = vec![0];
        levels[1] = vec![1];
        levels[2] = vec![2];
        levels[3] = vec![3];
        levels[4] = vec![4];
        levels[5] = vec![5];
        levels[8] = vec![5];
        levels
    };
    let dim_and_unbold = {
        let mut levels = vec![vec![]; 6];
        levels[4] = vec![1, 2];
        levels[5] = vec![2, 3];
        levels
    };
    let dim_over_color = {
        let mut levels = vec![vec![]; 5];
        levels[0] = vec![0, 1, 2];
        levels[4] = vec![1, 2, 3];
        levels
    };
    vec![
        ("plain", component("text", None, payload("", &[], word))),
        (
            "emphasis_0",
            component("text", None, payload("", &level(0, &[1, 2]), word)),
        ),
        (
            "emphasis_1",
            component("text", None, payload("", &level(1, &[1, 2]), word)),
        ),
        (
            "emphasis_2",
            component("text", None, payload("", &level(2, &[1, 2]), word)),
        ),
        (
            "emphasis_3",
            component("text", None, payload("", &level(3, &[1, 2]), word)),
        ),
        (
            "dim",
            component("text", None, payload("", &level(4, &[1, 2]), word)),
        ),
        (
            "unbold",
            component("text", None, payload("", &level(5, &[1, 2]), word)),
        ),
        (
            "error",
            component("text", None, payload("", &level(6, &[1, 2]), word)),
        ),
        (
            "success",
            component("text", None, payload("", &level(7, &[1, 2]), word)),
        ),
        (
            "italic",
            component("text", None, payload("", &level(8, &[1, 2]), word)),
        ),
        (
            "rgb",
            component("text", None, payload("", &rgb_level, word)),
        ),
        ("mixed", component("text", None, payload("", &mixed, word))),
        (
            "dim_and_unbold",
            component("text", None, payload("", &dim_and_unbold, word)),
        ),
        (
            "dim_over_color",
            component("text", None, payload("", &dim_over_color, word)),
        ),
        ("selected", component("text", None, payload("x", &[], word))),
        ("opaque", component("text", None, payload("z", &[], word))),
        (
            "selected_opaque",
            component("text", None, payload("xz", &level(0, &[1]), word)),
        ),
        (
            "disabled",
            component("text", None, payload("d", &level(0, &[1]), word)),
        ),
        (
            "disabled_opaque",
            component("text", None, payload("zd", &level(0, &[1]), word)),
        ),
        (
            "opaque_with_width",
            component(
                "text",
                Some("2/0/12/1"),
                payload("z", &level(2, &[0]), word),
            ),
        ),
        (
            "plain_with_width",
            component("text", Some("2/0/12/1"), payload("", &[], word)),
        ),
        (
            "selected_with_width",
            component("text", Some("2/0/12/1"), payload("x", &[], word)),
        ),
    ]
}

fn ribbon_cases() -> Vec<(&'static str, String)> {
    let word = "Tab #1";
    vec![
        (
            "unselected",
            component("ribbon", None, payload("", &[], word)),
        ),
        (
            "selected",
            component("ribbon", None, payload("x", &[], word)),
        ),
        (
            "disabled",
            component("ribbon", None, payload("d", &[], word)),
        ),
        (
            "emphasis",
            component("ribbon", None, payload("", &level(0, &[0, 1]), word)),
        ),
        (
            "selected_emphasis",
            component("ribbon", None, payload("x", &level(3, &[0, 1]), word)),
        ),
        (
            "italic",
            component("ribbon", None, payload("", &level(8, &[0, 1, 2]), word)),
        ),
        (
            "two_in_a_row",
            format!(
                "{}{}",
                component("ribbon", None, payload("x", &[], "one")),
                component("ribbon", None, payload("", &[], "two"))
            ),
        ),
        (
            "with_coordinates",
            component("ribbon", Some("3/0/12/1"), payload("", &[], word)),
        ),
    ]
}

#[test]
fn text_component_styles() {
    assert_snapshot!(render_cases(&text_cases(), 16, false));
}

#[test]
fn ribbon_component_styles_with_arrows() {
    assert_snapshot!(render_cases(&ribbon_cases(), 20, false));
}

#[test]
fn ribbon_component_styles_simplified() {
    assert_snapshot!(render_cases(&ribbon_cases(), 20, true));
}

#[test]
fn text_mixed_with_plain_ansi_keeps_both_styles() {
    let bytes = format!(
        "\u{1b}[1;38;2;1;2;3;48;2;4;5;6mAB\u{1b}[0m{}\u{1b}[38;5;100mCD\u{1b}[0m\u{1b}[48;5;20m\u{1b}[0K",
        component("text", None, payload("", &level(0, &[0]), "xy"))
    );
    assert_snapshot!(render_plugin_output(&bytes, 1, 12, Style::default(), false));
}

fn attribute_payload(flags: &str, attributes: &[(&str, &[usize])], text: &str) -> String {
    let mut encoded_levels = "$".repeat(9);
    for (attribute, indices) in attributes {
        let mut entries = vec![format!("s{}", attribute)];
        entries.extend(indices.iter().map(|index| index.to_string()));
        encoded_levels.push_str(&entries.join(","));
        encoded_levels.push('$');
    }
    format!("{}{}{}", flags, encoded_levels, bytes_of(text))
}

fn with_dim_and_unbold(attributes: &[(&str, &[usize])], text: &str) -> String {
    let mut levels = vec![vec![]; 6];
    levels[4] = vec![0, 1];
    levels[5] = vec![0, 1, 2, 3];
    let mut payload = String::new();
    for level in levels {
        let entries: Vec<String> = level.iter().map(|index| index.to_string()).collect();
        payload.push_str(&entries.join(","));
        payload.push('$');
    }
    payload.push_str(&"$".repeat(3));
    for (attribute, indices) in attributes {
        let mut entries = vec![format!("s{}", attribute)];
        entries.extend(indices.iter().map(|index| index.to_string()));
        payload.push_str(&entries.join(","));
        payload.push('$');
    }
    format!("z{}{}", payload, bytes_of(text))
}

fn attribute_cases() -> Vec<(&'static str, String)> {
    let word = "abcdef";
    vec![
        (
            "dim keep color keeps the colour",
            component(
                "text",
                None,
                attribute_payload("z", &[("dc", &[0, 1])], word),
            ),
        ),
        (
            "dim keep color over an emphasis",
            component(
                "text",
                None,
                format!("z0,1{}sdc,0,1${}", "$".repeat(9), bytes_of(word)),
            ),
        ),
        (
            "dim and unbold together",
            component("text", None, with_dim_and_unbold(&[("dc", &[2, 3])], word)),
        ),
        (
            "default colour",
            component(
                "text",
                None,
                attribute_payload("", &[("df", &[0, 1, 2])], word),
            ),
        ),
        (
            "separator colour",
            component("text", None, attribute_payload("z", &[("sc", &[1])], word)),
        ),
        (
            "selected characters",
            component(
                "text",
                None,
                attribute_payload("z", &[("sl", &[2, 3])], word),
            ),
        ),
        (
            "player colours",
            component(
                "text",
                None,
                attribute_payload("z", &[("p1", &[0]), ("p2", &[1]), ("p11", &[2])], word),
            ),
        ),
        (
            "an unknown attribute is ignored",
            component("text", None, attribute_payload("", &[("q", &[0, 1])], word)),
        ),
        (
            "disabled text drops attributes",
            component("text", None, attribute_payload("d", &[("sl", &[1])], word)),
        ),
    ]
}

fn ribbon_state_cases() -> Vec<(&'static str, String)> {
    let word = "Tab #1";
    vec![
        (
            "hovered",
            component("ribbon", None, payload("h", &[], word)),
        ),
        (
            "hovered with emphasis",
            component("ribbon", None, payload("h", &level(3, &[0, 1]), word)),
        ),
        (
            "alternate",
            component("ribbon", None, payload("a", &[], word)),
        ),
        (
            "alternate with separator coloured brackets",
            component(
                "ribbon",
                None,
                attribute_payload("a", &[("sc", &[0, 5])], "<k> ab"),
            ),
        ),
        (
            "overflow",
            component("ribbon", None, payload("o", &[], word)),
        ),
        (
            "unpadded",
            component("ribbon", None, payload("n", &[], word)),
        ),
        (
            "selected characters in a hovered ribbon",
            component(
                "ribbon",
                None,
                attribute_payload("h", &[("sl", &[4, 5])], word),
            ),
        ),
        (
            "player colours inside a ribbon",
            component(
                "ribbon",
                None,
                attribute_payload("xn", &[("p3", &[2]), ("p4", &[3])], "a [  ]"),
            ),
        ),
        (
            "mode separator",
            "\u{1b}Pzmode_separator;\u{1b}\\".to_owned(),
        ),
        (
            "mode separator with a label",
            format!("\u{1b}Pzmode_separator;{}\u{1b}\\", bytes_of("SEARCHING")),
        ),
        (
            "dimmed mode separator with a label",
            format!("\u{1b}Pzmode_separator;d{}\u{1b}\\", bytes_of("SEARCHING")),
        ),
    ]
}

fn hover_theme_cases() -> String {
    let mut styling = Styling::default();
    styling.ribbon_hover = None;
    let style = Style {
        colors: styling,
        ..Style::default()
    };
    render_plugin_output(
        &component("ribbon", None, payload("h", &[], "fallback")),
        1,
        20,
        style,
        false,
    )
}

#[test]
fn text_attributes() {
    assert_snapshot!(render_cases(&attribute_cases(), 20, false));
}

#[test]
fn ribbon_states_with_arrows() {
    assert_snapshot!(render_cases(&ribbon_state_cases(), 24, false));
}

#[test]
fn ribbon_states_simplified() {
    assert_snapshot!(render_cases(&ribbon_state_cases(), 24, true));
}

#[test]
fn a_hovered_ribbon_without_a_hover_theme_uses_the_fallback() {
    assert_snapshot!(hover_theme_cases());
}
