use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use zellij_tile::prelude::*;

macro_rules! path_char {
    () => {
        r#"[A-Za-z0-9_./\-+@%,#=~!\$\{\}]"#
    };
}

// Parentheses and brackets only count as part of a path in balanced groups, as
// in Next.js and SvelteKit routes: `app/(protected)`, `[id]`, `[[...slug]]`.
// A lone one is punctuation around the path, as in `(see ./src/main.rs)`.
macro_rules! path_group {
    () => {
        concat!(
            r"\(",
            path_char!(),
            r"*\)|\[\[",
            path_char!(),
            r"*\]\]|\[",
            path_char!(),
            r"*\]"
        )
    };
}

macro_rules! path_unit {
    () => {
        concat!("(?:", path_char!(), "|", path_group!(), ")")
    };
}

// What a path can end with: not `.`, `,` or `!`, which after a path are
// sentence punctuation, as in `see src/main.rs.`
macro_rules! path_end {
    () => {
        concat!(r#"(?:[A-Za-z0-9_\-+@%#=~$\{\}]|"#, path_group!(), ")")
    };
}

// The rest of a path after a `/`. It can also end in `/` or a `..` component.
macro_rules! path_tail {
    () => {
        concat!(
            "(?:",
            path_unit!(),
            "*(?:",
            path_end!(),
            "|/)|(?:",
            path_unit!(),
            r"*/)?\.\.)"
        )
    };
}

// What can come right before a path: whitespace, or an opening quote, backtick,
// parenthesis or bracket, as in `File "app/main.py"` or `[src/main.rs:3:5]`.
macro_rules! before_path {
    () => {
        r#"(?:^|[\s"'`(\[])"#
    };
}

// What can come right after a path: sentence punctuation and closing quotes,
// backticks, parentheses or brackets, then `:`, whitespace or the end of the
// line. Dotted code like `src.len()` therefore doesn't link `src`.
macro_rules! after_path {
    () => {
        r#"[.,;!?"'`)\]]*(?::|\s|$)"#
    };
}

const FILE_PATH_REGEX: &str = concat!(
    before_path!(),
    r#"((?:(?:\./|\.\./|/)"#,
    path_tail!(),
    "|~/",
    path_tail!(),
    r#"|\$\{?[A-Za-z_][A-Za-z0-9_]*\}?/"#,
    path_tail!(),
    r#")(?::\d+(?::\d+)?)?)"#,
    after_path!(),
);

const CWD_CONTEXT_KEY: &str = "cwd";

#[derive(Default)]
pub struct Link {
    slots: BTreeSet<SlotId>,
    initialized: bool,
    known_terminal_panes: HashSet<PaneId>,
    pane_cwds: HashMap<PaneId, PathBuf>,
    pane_dir_entries: HashMap<PaneId, Vec<String>>,
    env_vars: BTreeMap<String, String>,
}

impl Link {
    pub fn has_slots(&self) -> bool {
        !self.slots.is_empty()
    }

    pub fn slot_added(&mut self, slot: &Slot) {
        self.slots.insert(slot.id);
        if !self.initialized {
            self.initialized = true;
            subscribe(&[
                EventType::PaneUpdate,
                EventType::HighlightClicked,
                EventType::CwdChanged,
            ]);
            change_host_folder(PathBuf::from("/"));
            self.env_vars = get_session_environment_variables();
        }
    }

    pub fn slot_removed(&mut self, slot_id: SlotId) {
        self.slots.remove(&slot_id);
    }

    pub fn update(&mut self, event: &Event) {
        match event {
            Event::PaneUpdate(pane_manifest) => {
                self.handle_pane_update(pane_manifest);
            },
            Event::HighlightClicked {
                matched_string,
                context,
                ..
            } => {
                self.handle_highlight_clicked(matched_string.clone(), context.clone());
            },
            Event::CwdChanged(pane_id, new_cwd, _focused_client_ids) => {
                self.handle_cwd_changed(*pane_id, new_cwd.clone());
            },
            _ => {},
        }
    }
}

impl Link {
    fn handle_pane_update(&mut self, pane_manifest: &PaneManifest) {
        let mut current_panes: HashSet<PaneId> = HashSet::new();

        for (_tab_index, panes) in &pane_manifest.panes {
            for pane_info in panes {
                if !pane_info.is_plugin {
                    let pane_id = PaneId::Terminal(pane_info.id);
                    current_panes.insert(pane_id);
                }
            }
        }

        for &pane_id in &current_panes {
            if !self.known_terminal_panes.contains(&pane_id) {
                if let Ok(cwd) = get_pane_cwd(pane_id) {
                    self.scan_and_store_dir_entries(pane_id, &cwd);
                    self.pane_cwds.insert(pane_id, cwd);
                }
                self.set_all_highlights_for_pane(pane_id);
            }
        }

        for &pane_id in &self.known_terminal_panes {
            if !current_panes.contains(&pane_id) {
                self.pane_cwds.remove(&pane_id);
                self.pane_dir_entries.remove(&pane_id);
            }
        }

        self.known_terminal_panes = current_panes;
    }

    fn handle_cwd_changed(&mut self, pane_id: PaneId, new_cwd: PathBuf) {
        let old_cwd = self.pane_cwds.get(&pane_id);
        if old_cwd == Some(&new_cwd) {
            return;
        }

        self.pane_cwds.insert(pane_id, new_cwd.clone());
        self.scan_and_store_dir_entries(pane_id, &new_cwd);

        clear_pane_highlights(pane_id);
        self.set_all_highlights_for_pane(pane_id);
    }

    fn handle_highlight_clicked(&self, matched_string: String, context: BTreeMap<String, String>) {
        let cwd = context.get(CWD_CONTEXT_KEY).map(String::as_str);
        let (path_str, line_number) = parse_path_and_line(&matched_string);
        let path_str = path_str.trim();

        // tsc and MSBuild print locations as `src/app.ts(3,7)`. Try the path as
        // printed first, so a file that really is named `notes(1)` still opens.
        let found = self
            .find_on_host(path_str, cwd)
            .map(|(path, metadata)| (path, metadata, line_number))
            .or_else(|| {
                let (path_str, line) = split_paren_location(path_str)?;
                self.find_on_host(path_str, cwd)
                    .map(|(path, metadata)| (path, metadata, Some(line)))
            });
        let Some((absolute_path, metadata, line_number)) = found else {
            return;
        };

        if metadata.is_dir() {
            let mut args = BTreeMap::new();
            let mut configuration = BTreeMap::new();
            args.insert("open_directly".to_owned(), "true".to_owned());
            configuration.insert("caller_cwd".to_owned(), absolute_path.display().to_string());
            pipe_message_to_plugin(
                MessageToPlugin::new("filepicker")
                    .with_plugin_url("filepicker")
                    .new_plugin_instance_should_have_pane_title(&format!(
                        "Browse: {}",
                        absolute_path.display()
                    ))
                    .new_plugin_instance_should_be_focused()
                    .new_plugin_instance_should_have_cwd(absolute_path)
                    .with_args(args)
                    .with_plugin_config(configuration),
            );
        } else {
            let mut file_to_open = FileToOpen::new(&absolute_path);
            if let Some(line) = line_number {
                file_to_open = file_to_open.with_line_number(line);
            }
            open_file_floating(file_to_open, None, BTreeMap::new());
        }
    }

    fn find_on_host(
        &self,
        path_str: &str,
        cwd: Option<&str>,
    ) -> Option<(PathBuf, std::fs::Metadata)> {
        let expanded = expand_path(path_str, &self.env_vars);
        let absolute_path = if expanded.starts_with('/') {
            PathBuf::from(expanded)
        } else if let Some(cwd) = cwd {
            PathBuf::from(cwd).join(expanded)
        } else {
            PathBuf::from(expanded)
        };
        let host_path =
            Path::new("/host").join(absolute_path.strip_prefix("/").unwrap_or(&absolute_path));
        let metadata = std::fs::metadata(&host_path).ok()?;
        Some((absolute_path, metadata))
    }

    fn set_all_highlights_for_pane(&self, pane_id: PaneId) {
        let mut highlights = Vec::new();

        let context = self.cwd_context_for_pane(pane_id);

        highlights.push(link_highlight(FILE_PATH_REGEX.to_owned(), context.clone()));

        if let Some(pattern) = self
            .pane_dir_entries
            .get(&pane_id)
            .and_then(|entries| dir_entries_pattern(entries))
        {
            highlights.push(link_highlight(pattern, context));
        }

        set_pane_regex_highlights(pane_id, highlights);
    }

    fn scan_and_store_dir_entries(&mut self, pane_id: PaneId, cwd: &Path) {
        let host_path = Path::new("/host").join(cwd.strip_prefix("/").unwrap_or(cwd));
        let dir_entries = scan_directory(&host_path);
        self.pane_dir_entries.insert(pane_id, dir_entries);
    }

    fn cwd_context_for_pane(&self, pane_id: PaneId) -> BTreeMap<String, String> {
        let mut context = BTreeMap::new();
        if let Some(cwd) = self.pane_cwds.get(&pane_id) {
            context.insert(CWD_CONTEXT_KEY.to_owned(), cwd.display().to_string());
        }
        context
    }
}

const MAX_DIR_ENTRIES: usize = 500;

const PATH_TAIL: &str = path_tail!();
const BEFORE_PATH: &str = before_path!();
const AFTER_PATH: &str = after_path!();

fn link_highlight(pattern: String, context: BTreeMap<String, String>) -> RegexHighlight {
    RegexHighlight {
        pattern,
        style: HighlightStyle::None,
        layer: HighlightLayer::Hint,
        context,
        on_hover: true,
        bold: false,
        italic: true,
        underline: true,
        tooltip_text: Some("Open".to_string()),
    }
}

fn dir_entries_pattern(entries: &[String]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = entries.iter().map(|e| e.as_str()).collect();
    names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    names.dedup();
    let alternatives = names
        .iter()
        .map(|name| regex_escape(name))
        .collect::<Vec<_>>()
        .join("|");
    Some(format!(
        "{BEFORE_PATH}((?:{alternatives})(?:/(?:{PATH_TAIL})?)?(?::\\d+(?::\\d+)?)?){AFTER_PATH}"
    ))
}

fn scan_directory(path: &Path) -> Vec<String> {
    let mut entries = Vec::new();
    let read_dir = match std::fs::read_dir(path) {
        Ok(rd) => rd,
        Err(_) => return entries,
    };
    for entry in read_dir {
        if let Ok(entry) = entry {
            if let Some(name) = entry.file_name().to_str() {
                entries.push(name.to_owned());
                if entries.len() > MAX_DIR_ENTRIES {
                    return Vec::new();
                }
            }
        }
    }
    entries
}

fn regex_escape(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' => {
                escaped.push('\\');
                escaped.push(c);
            },
            _ => escaped.push(c),
        }
    }
    escaped
}

fn expand_path(path: &str, env_vars: &BTreeMap<String, String>) -> String {
    let after_tilde = if path == "~" {
        match env_vars.get("HOME") {
            Some(home) => home.clone(),
            None => path.to_owned(),
        }
    } else if let Some(rest) = path.strip_prefix("~/") {
        match env_vars.get("HOME") {
            Some(home) => format!("{}/{}", home, rest),
            None => path.to_owned(),
        }
    } else {
        path.to_owned()
    };

    let bytes = after_tilde.as_bytes();
    let len = bytes.len();
    let mut result = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        if bytes[i] == b'$' && i + 1 < len {
            let (var_name, end_idx) = if bytes[i + 1] == b'{' {
                if let Some(close) = after_tilde[i + 2..].find('}') {
                    let name = &after_tilde[i + 2..i + 2 + close];
                    (name, i + 2 + close + 1)
                } else {
                    result.push('$');
                    i += 1;
                    continue;
                }
            } else {
                let start = i + 1;
                if start < len && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') {
                    let mut end = start + 1;
                    while end < len && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                        end += 1;
                    }
                    (&after_tilde[start..end], end)
                } else {
                    result.push('$');
                    i += 1;
                    continue;
                }
            };

            if let Some(value) = env_vars.get(var_name) {
                result.push_str(value);
            } else {
                result.push_str(&after_tilde[i..end_idx]);
            }
            i = end_idx;
        } else {
            let ch = after_tilde[i..].chars().next().unwrap();
            result.push(ch);
            i += ch.len_utf8();
        }
    }

    result
}

fn parse_path_and_line(matched_string: &str) -> (&str, Option<usize>) {
    let mut end = matched_string.len();
    let mut numeric_segments: Vec<(usize, &str)> = Vec::new();

    loop {
        if end == 0 {
            break;
        }
        let search_region = &matched_string[..end];
        if let Some(colon_pos) = search_region.rfind(':') {
            let segment = &matched_string[colon_pos + 1..end];
            if !segment.is_empty() && segment.chars().all(|c| c.is_ascii_digit()) {
                numeric_segments.push((colon_pos, segment));
                end = colon_pos;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    numeric_segments.reverse();

    match numeric_segments.first() {
        None => (matched_string, None),
        Some(&(colon_pos, line_str)) => {
            let path = &matched_string[..colon_pos];
            (path, line_str.parse::<usize>().ok())
        },
    }
}

/// Splits a trailing `(line)` or `(line,col)` off a path, the way tsc and
/// MSBuild print locations: `src/app.ts(3,7)` becomes `("src/app.ts", 3)`.
fn split_paren_location(path: &str) -> Option<(&str, usize)> {
    let inner = path.strip_suffix(')')?;
    let open = inner.rfind('(')?;
    let (path, location) = (&inner[..open], &inner[open + 1..]);
    let numbers: Vec<&str> = location.split(',').collect();
    let all_digits = numbers
        .iter()
        .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if path.is_empty() || numbers.len() > 2 || !all_digits {
        return None;
    }
    numbers[0].parse().ok().map(|line| (path, line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_path_and_line_simple_path() {
        let (path, line) = parse_path_and_line("src/main.rs");
        assert_eq!(path, "src/main.rs");
        assert_eq!(line, None);
    }

    #[test]
    fn parse_path_and_line_with_line_number() {
        let (path, line) = parse_path_and_line("src/main.rs:42");
        assert_eq!(path, "src/main.rs");
        assert_eq!(line, Some(42));
    }

    #[test]
    fn parse_path_and_line_with_line_and_col() {
        let (path, line) = parse_path_and_line("src/main.rs:42:10");
        assert_eq!(path, "src/main.rs");
        assert_eq!(line, Some(42));
    }

    #[test]
    fn parse_path_and_line_no_trailing_number() {
        let (path, line) = parse_path_and_line("src/main.rs:");
        assert_eq!(path, "src/main.rs:");
        assert_eq!(line, None);
    }

    #[test]
    fn expand_path_tilde() {
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), "/home/user".into());
        assert_eq!(expand_path("~/foo/bar", &env), "/home/user/foo/bar");
    }

    #[test]
    fn expand_path_env_var() {
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), "/home/user".into());
        assert_eq!(expand_path("$HOME/foo", &env), "/home/user/foo");
    }

    #[test]
    fn expand_path_braced_var() {
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), "/home/user".into());
        assert_eq!(expand_path("${HOME}/foo", &env), "/home/user/foo");
    }

    #[test]
    fn expand_path_unknown_var_preserved() {
        let env = BTreeMap::new();
        assert_eq!(expand_path("$UNKNOWN/foo", &env), "$UNKNOWN/foo");
    }

    #[test]
    fn expand_path_no_expansion_needed() {
        let env = BTreeMap::new();
        assert_eq!(expand_path("/absolute/path", &env), "/absolute/path");
    }

    #[test]
    fn expand_path_preserves_unicode() {
        let env = BTreeMap::new();
        assert_eq!(
            expand_path("/tmp/项目/ファイル🚀.rs", &env),
            "/tmp/项目/ファイル🚀.rs"
        );
    }

    #[test]
    fn expand_path_preserves_unicode_after_env_expansion() {
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), "/home/用户".into());
        assert_eq!(
            expand_path("$HOME/项目/ファイル🚀.rs", &env),
            "/home/用户/项目/ファイル🚀.rs"
        );
    }

    #[test]
    fn non_ascii_dir_entry_survives_expansion() {
        let entries = vec!["项目".to_owned(), "Café".to_owned()];
        let regex = regex::Regex::new(&dir_entries_pattern(&entries).unwrap()).unwrap();
        let env = BTreeMap::new();
        for name in ["项目", "Café"] {
            let text = format!("ls: {name} other");
            let matched = regex.captures(&text).unwrap().get(1).unwrap().as_str();
            assert_eq!(matched, name);
            assert_eq!(expand_path(matched, &env), name);
        }
    }

    #[test]
    fn tilde_path_with_non_ascii_home_survives_expansion() {
        let regex = regex::Regex::new(FILE_PATH_REGEX).unwrap();
        let matched = regex
            .captures("see ~/notes.md")
            .unwrap()
            .get(1)
            .unwrap()
            .as_str();
        assert_eq!(matched, "~/notes.md");
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), "/home/用户".into());
        assert_eq!(expand_path(matched, &env), "/home/用户/notes.md");
    }

    #[test]
    fn regex_escape_special_chars() {
        assert_eq!(regex_escape("file.txt"), r"file\.txt");
        assert_eq!(regex_escape("a+b*c?"), r"a\+b\*c\?");
        assert_eq!(regex_escape("(foo)[bar]{baz}"), r"\(foo\)\[bar\]\{baz\}");
    }

    #[test]
    fn regex_escape_no_special_chars() {
        assert_eq!(regex_escape("foobar"), "foobar");
        assert_eq!(regex_escape("hello_world"), "hello_world");
    }

    #[test]
    fn dir_entries_pattern_empty_is_none() {
        assert_eq!(dir_entries_pattern(&[]), None);
    }

    #[test]
    fn dir_entries_pattern_combines_and_escapes() {
        let entries = vec!["a.rs".to_owned(), "Cargo.toml".to_owned(), "(x)".to_owned()];
        let pattern = dir_entries_pattern(&entries).unwrap();
        assert_eq!(
            pattern,
            format!(
                "{BEFORE_PATH}((?:Cargo\\.toml|a\\.rs|\\(x\\))(?:/(?:{PATH_TAIL})?)?(?::\\d+(?::\\d+)?)?){AFTER_PATH}"
            )
        );
    }

    fn collect_matches(pattern: &str, text: &str) -> Vec<String> {
        let regex = regex::Regex::new(pattern).unwrap();
        let mut found = vec![];
        let mut pos = 0;
        while pos <= text.len() {
            let Some(captures) = regex.captures_at(text, pos) else {
                break;
            };
            let m = captures.get(1).unwrap();
            found.push(m.as_str().to_owned());
            pos = m.end().max(pos + 1);
        }
        found
    }

    #[test]
    fn dir_entries_pattern_matches_space_separated_names() {
        let entries = vec!["src".to_owned(), "Cargo.toml".to_owned()];
        let pattern = dir_entries_pattern(&entries).unwrap();
        let text = "Cargo.toml src src/main.rs:12 other";
        assert_eq!(
            collect_matches(&pattern, text),
            vec!["Cargo.toml", "src", "src/main.rs:12"]
        );
    }

    #[test]
    fn file_path_regex_matches_balanced_parentheses() {
        for path in [
            "./app/(protected)/dashboard/page.tsx",
            "./app/(protected)/page.tsx:12:5",
            "./app/(..)(..)photo/[id]/page.tsx",
            "~/site/src/routes/(app)/+page.svelte",
            "/srv/app/(auth)/login/page.tsx",
        ] {
            let text = format!("error in {path}: failed");
            assert_eq!(collect_matches(FILE_PATH_REGEX, &text), vec![path]);
        }
    }

    #[test]
    fn a_lone_parenthesis_is_not_part_of_the_path() {
        assert_eq!(
            collect_matches(FILE_PATH_REGEX, "(see ./src/main.rs)"),
            vec!["./src/main.rs"]
        );
        assert_eq!(
            collect_matches(FILE_PATH_REGEX, "see ./src/main.rs) here"),
            vec!["./src/main.rs"]
        );
        assert_eq!(
            collect_matches(FILE_PATH_REGEX, "see ./src/(main.rs here"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn trailing_punctuation_is_not_part_of_the_path() {
        let entries = ["Documents", "Cargo.toml", "src"].map(String::from);
        let pattern = dir_entries_pattern(&entries).unwrap();
        assert_eq!(
            collect_matches(&pattern, "touch Documents/test, then Documents/test."),
            vec!["Documents/test", "Documents/test"]
        );
        assert_eq!(
            collect_matches(
                &pattern,
                "edit Cargo.toml, src/lib.rs; src/main.rs? src/a.rs! src/b.rs..."
            ),
            vec![
                "Cargo.toml",
                "src/lib.rs",
                "src/main.rs",
                "src/a.rs",
                "src/b.rs"
            ]
        );
        assert_eq!(
            collect_matches(
                FILE_PATH_REGEX,
                "see ./foo.rs, ~/notes.md. $HOME/a.txt; /etc/hosts?"
            ),
            vec!["./foo.rs", "~/notes.md", "$HOME/a.txt", "/etc/hosts"]
        );
    }

    #[test]
    fn line_numbers_are_kept_before_trailing_punctuation() {
        assert_eq!(
            collect_matches(FILE_PATH_REGEX, "./src/main.rs:42, /tmp/foo.rs:10:5."),
            vec!["./src/main.rs:42", "/tmp/foo.rs:10:5"]
        );
    }

    #[test]
    fn punctuation_inside_a_name_stays() {
        assert_eq!(
            collect_matches(FILE_PATH_REGEX, "./a,b.txt, ./v1.2/x.tar.gz."),
            vec!["./a,b.txt", "./v1.2/x.tar.gz"]
        );
        // A name in the current folder that really ends in punctuation.
        let entries = ["note.", "note", "item,"].map(String::from);
        let pattern = dir_entries_pattern(&entries).unwrap();
        assert_eq!(
            collect_matches(&pattern, "note. item, note,"),
            vec!["note.", "item,", "note"]
        );
    }

    #[test]
    fn dotted_code_is_not_a_path() {
        let entries = ["src", "Documents"].map(String::from);
        let pattern = dir_entries_pattern(&entries).unwrap();
        assert_eq!(
            collect_matches(&pattern, "src.len() and Documents.iter()"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn dot_components_and_trailing_slashes_stay() {
        assert_eq!(
            collect_matches(FILE_PATH_REGEX, "../.. /tmp/. ./.."),
            vec!["../..", "/tmp/", "./.."]
        );
        let pattern = dir_entries_pattern(&["Documents".to_owned()]).unwrap();
        assert_eq!(
            collect_matches(&pattern, "Documents/.. Documents/ Documents/."),
            vec!["Documents/..", "Documents/", "Documents/"]
        );
    }

    #[test]
    fn paths_wrapped_in_quotes_backticks_or_brackets() {
        for (text, path) in [
            (
                r#"  File "/usr/lib/python3.12/runpy.py", line 198"#,
                "/usr/lib/python3.12/runpy.py",
            ),
            (
                "    at Object.<anonymous> (/home/u/app.js:3:9)",
                "/home/u/app.js:3:9",
            ),
            ("error: couldn't read './foo.rs': no such file", "./foo.rs"),
            ("Updated `./README.md`.", "./README.md"),
        ] {
            assert_eq!(collect_matches(FILE_PATH_REGEX, text), vec![path]);
        }
        let entries = ["src", "app", "Makefile"].map(String::from);
        let pattern = dir_entries_pattern(&entries).unwrap();
        for (text, path) in [
            ("[src/main.rs:3:5] x = 5", "src/main.rs:3:5"),
            ("make: *** [Makefile:12: all] Error 1", "Makefile:12"),
            (r#"  File "app/main.py", line 3"#, "app/main.py"),
        ] {
            assert_eq!(collect_matches(&pattern, text), vec![path]);
        }
    }

    #[test]
    fn a_path_can_end_in_a_group_before_punctuation() {
        let pattern = dir_entries_pattern(&["app".to_owned()]).unwrap();
        assert_eq!(
            collect_matches(&pattern, "app/(protected). app/[id], [app/[id]]"),
            vec!["app/(protected)", "app/[id]", "app/[id]"]
        );
        assert_eq!(
            collect_matches(
                FILE_PATH_REGEX,
                "./app/[[...slug]]/page.tsx, ./app/[...slug]."
            ),
            vec!["./app/[[...slug]]/page.tsx", "./app/[...slug]"]
        );
    }

    #[test]
    fn dir_entries_pattern_matches_balanced_parentheses() {
        let pattern = dir_entries_pattern(&["app".to_owned()]).unwrap();
        assert_eq!(
            collect_matches(&pattern, "app/(protected)/dashboard/page.tsx"),
            vec!["app/(protected)/dashboard/page.tsx"]
        );
        assert_eq!(
            collect_matches(
                &pattern,
                "\tmodified:   app/(protected)/dashboard/layout.tsx"
            ),
            vec!["app/(protected)/dashboard/layout.tsx"]
        );
    }

    #[test]
    fn tsc_location_is_matched_and_split_off() {
        let pattern = dir_entries_pattern(&["src".to_owned()]).unwrap();
        let found = collect_matches(&pattern, "src/app.ts(3,7): error TS2322: oops");
        assert_eq!(found, vec!["src/app.ts(3,7)"]);
        assert_eq!(split_paren_location(&found[0]), Some(("src/app.ts", 3)));
    }

    #[test]
    fn split_paren_location_cases() {
        assert_eq!(split_paren_location("a.ts(12)"), Some(("a.ts", 12)));
        assert_eq!(split_paren_location("a.ts(12,4)"), Some(("a.ts", 12)));
        assert_eq!(split_paren_location("app/(protected)"), None);
        assert_eq!(split_paren_location("notes(draft)"), None);
        assert_eq!(split_paren_location("a.ts(1,2,3)"), None);
        assert_eq!(split_paren_location("a.ts(,3)"), None);
        assert_eq!(split_paren_location("(3,7)"), None);
        assert_eq!(split_paren_location("a.ts"), None);
    }

    #[test]
    fn scan_directory_returns_entries() {
        use std::fs;
        let dir = std::env::temp_dir().join("zellij_test_scan_dir");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file1.txt"), "").unwrap();
        fs::write(dir.join("file2.rs"), "").unwrap();
        fs::create_dir(dir.join("subdir")).unwrap();
        let mut entries = scan_directory(&dir);
        entries.sort();
        assert_eq!(entries, vec!["file1.txt", "file2.rs", "subdir"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
