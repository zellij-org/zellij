use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use zellij_tile::prelude::*;

macro_rules! path_chars {
    () => {
        r#"[A-Za-z0-9_./\-+@%,#=~!\$\{\}\[\]]"#
    };
}

// Characters allowed at the end of a path segment. Excludes trailing sentence
// punctuation (`.`, `,`, `!`) and `/`, which are handled separately so trailing
// slashes and `..` components keep working without swallowing sentence punctuation.
macro_rules! path_end_char {
    () => {
        r#"[A-Za-z0-9_\-+@%#=~$\{\}\[\]]"#
    };
}

// Remainder of a path after a `/` that does not swallow trailing sentence
// punctuation, while still matching trailing `/` and `..` path components.
macro_rules! path_tail {
    () => {
        concat!(
            "(?:\\.\\.|",
            path_chars!(),
            "*(?:",
            path_end_char!(),
            "|/\\.\\.|/))"
        )
    };
}

// Trailing boundary outside capture group 1: allows sentence punctuation only
// when followed by `:`, whitespace, or end of line so dot-separated identifiers
// like `src.len()` do not falsely match.
macro_rules! trailing_boundary {
    () => {
        r#"(?:[.,;!?]*(?::|\s|$))"#
    };
}

const FILE_PATH_REGEX: &str = concat!(
    r#"(?:^|\s)((?:(?:\./|\.\./|/|~/|\$\{?[A-Za-z_][A-Za-z0-9_]*\}?/)"#,
    path_tail!(),
    r#")(?::\d+(?::\d+)?)?)"#,
    trailing_boundary!(),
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
        let Some((absolute_path, line_number, is_dir)) = resolve_clickable_target(
            &matched_string,
            context.get(CWD_CONTEXT_KEY).map(String::as_str),
            &self.env_vars,
            Path::new("/host"),
        ) else {
            return;
        };

        if is_dir {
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
const TRAILING_BOUNDARY: &str = trailing_boundary!();

fn resolve_clickable_target(
    matched_string: &str,
    cwd: Option<&str>,
    env_vars: &BTreeMap<String, String>,
    host_root: &Path,
) -> Option<(PathBuf, Option<usize>, bool)> {
    if let Some(target) = resolve_exact_target(matched_string, cwd, env_vars, host_root) {
        return Some(target);
    }

    let trimmed = matched_string.trim();
    let stripped = strip_trailing_punctuation(trimmed);
    if stripped.is_empty() || stripped == trimmed {
        return None;
    }
    resolve_exact_target(stripped, cwd, env_vars, host_root)
}

fn resolve_exact_target(
    candidate: &str,
    cwd: Option<&str>,
    env_vars: &BTreeMap<String, String>,
    host_root: &Path,
) -> Option<(PathBuf, Option<usize>, bool)> {
    let (path_str, line_number) = parse_path_and_line(candidate);
    let path_str = path_str.trim();
    if path_str.is_empty() {
        return None;
    }
    let expanded = expand_path(path_str, env_vars);
    let path_str = expanded.as_str();

    let absolute_path = if path_str.starts_with('/') {
        PathBuf::from(path_str)
    } else if let Some(cwd) = cwd {
        PathBuf::from(cwd).join(path_str)
    } else {
        PathBuf::from(path_str)
    };

    let host_path = host_root.join(absolute_path.strip_prefix("/").unwrap_or(&absolute_path));
    let metadata = std::fs::metadata(&host_path).ok()?;
    Some((absolute_path, line_number, metadata.is_dir()))
}

fn strip_trailing_punctuation(s: &str) -> &str {
    let mut trimmed = s;
    let mut stripped_dot = false;
    while let Some(last) = trimmed.chars().next_back() {
        if !matches!(last, '.' | ',' | ';' | '!' | '?') {
            break;
        }
        if last == '.'
            && !stripped_dot
            && (trimmed == "."
                || trimmed == ".."
                || trimmed.ends_with("/.")
                || trimmed.ends_with("/.."))
        {
            break;
        }
        if last == '.' {
            stripped_dot = true;
        }
        trimmed = &trimmed[..trimmed.len() - last.len_utf8()];
    }
    trimmed
}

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
        "(?:^|\\s)((?:{alternatives})(?:/(?:{PATH_TAIL})?)?(?::\\d+(?::\\d+)?)?){TRAILING_BOUNDARY}"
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
            result.push(bytes[i] as char);
            i += 1;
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
                "(?:^|\\s)((?:Cargo\\.toml|a\\.rs|\\(x\\))(?:/(?:{PATH_TAIL})?)?(?::\\d+(?::\\d+)?)?){TRAILING_BOUNDARY}"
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
    fn dir_entries_pattern_excludes_trailing_punctuation() {
        let entries = vec![
            "Documents".to_owned(),
            "Cargo.toml".to_owned(),
            ".gitignore".to_owned(),
            "src".to_owned(),
        ];
        let pattern = dir_entries_pattern(&entries).unwrap();

        assert_eq!(
            collect_matches(&pattern, "Documents/test, Documents/test."),
            vec!["Documents/test", "Documents/test"]
        );
        assert_eq!(
            collect_matches(
                &pattern,
                "See Cargo.toml, .gitignore. Also Documents/test; Documents/test! Documents/test? Documents/test..."
            ),
            vec![
                "Cargo.toml",
                ".gitignore",
                "Documents/test",
                "Documents/test",
                "Documents/test",
                "Documents/test",
            ]
        );
        assert_eq!(
            collect_matches(&pattern, "src/main.rs:42, src/lib.rs:10:5. src/a.tar.gz,"),
            vec!["src/main.rs:42", "src/lib.rs:10:5", "src/a.tar.gz"]
        );
    }

    #[test]
    fn dir_entries_pattern_preserves_real_trailing_dot_or_comma_entries_and_boundaries() {
        let entries = vec![
            "Documents".to_owned(),
            "src".to_owned(),
            "note.".to_owned(),
            "note".to_owned(),
            "item,".to_owned(),
        ];
        let pattern = dir_entries_pattern(&entries).unwrap();

        // Real files in cwd that literally end with `.` or `,` still match cleanly.
        assert_eq!(
            collect_matches(&pattern, "note. note.. item, item,, note,"),
            vec!["note.", "note.", "item,", "item,", "note"]
        );
        // Dot-connected expressions like `src.len()` must not falsely match `src`.
        assert_eq!(
            collect_matches(&pattern, "src.len() note.foo"),
            Vec::<String>::new()
        );
        // Parent directory traversal, trailing slashes, and internal punctuation are preserved.
        assert_eq!(
            collect_matches(
                &pattern,
                "Documents/ Documents/. Documents/.. Documents/.., Documents/a,b.txt,"
            ),
            vec![
                "Documents/",
                "Documents/",
                "Documents/..",
                "Documents/..",
                "Documents/a,b.txt",
            ]
        );
    }

    #[test]
    fn file_path_regex_excludes_trailing_punctuation_and_preserves_valid_paths() {
        assert_eq!(
            collect_matches(
                FILE_PATH_REGEX,
                "./foo.rs, ./bar.rs. ../baz/file.tar.gz, /etc/hosts. ~/Documents/test, $HOME/a/b. ${HOME}/c/d;"
            ),
            vec![
                "./foo.rs",
                "./bar.rs",
                "../baz/file.tar.gz",
                "/etc/hosts",
                "~/Documents/test",
                "$HOME/a/b",
                "${HOME}/c/d",
            ]
        );
        assert_eq!(
            collect_matches(FILE_PATH_REGEX, "./src/main.rs:42, /tmp/foo.rs:10:5."),
            vec!["./src/main.rs:42", "/tmp/foo.rs:10:5"]
        );
        assert_eq!(
            collect_matches(
                FILE_PATH_REGEX,
                "./.gitignore. ../.. /tmp/.. ./.. /tmp/ /tmp/. ./a,b.txt,"
            ),
            vec![
                "./.gitignore",
                "../..",
                "/tmp/..",
                "./..",
                "/tmp/",
                "/tmp/",
                "./a,b.txt",
            ]
        );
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

    #[test]
    fn strip_trailing_punctuation_preserves_dot_components() {
        assert_eq!(
            strip_trailing_punctuation("Documents/test."),
            "Documents/test"
        );
        assert_eq!(
            strip_trailing_punctuation("Documents/test,"),
            "Documents/test"
        );
        assert_eq!(
            strip_trailing_punctuation("Documents/test..."),
            "Documents/test"
        );
        assert_eq!(
            strip_trailing_punctuation("Documents/test:42,"),
            "Documents/test:42"
        );
        assert_eq!(strip_trailing_punctuation("."), ".");
        assert_eq!(strip_trailing_punctuation(".."), "..");
        assert_eq!(strip_trailing_punctuation("./."), "./.");
        assert_eq!(strip_trailing_punctuation("Documents/.."), "Documents/..");
        assert_eq!(strip_trailing_punctuation("Documents/..,"), "Documents/..");
        assert_eq!(strip_trailing_punctuation("Documents/..."), "Documents/");
        assert_eq!(strip_trailing_punctuation("..."), "");
    }

    #[test]
    fn resolve_clickable_target_prefers_exact_match_and_falls_back_on_trailing_punctuation() {
        use std::fs;
        let host_root = std::env::temp_dir().join("zellij_test_resolve_clickable_target");
        let _ = fs::remove_dir_all(&host_root);
        let project = host_root.join("project");
        fs::create_dir_all(project.join("Documents")).unwrap();
        fs::write(project.join("Documents/test"), "").unwrap();
        fs::write(project.join("note."), "").unwrap();
        fs::write(project.join("note"), "").unwrap();
        fs::write(project.join("item,"), "").unwrap();

        let env = BTreeMap::new();
        let cwd = Some("/project");

        // Exact match on a normal file (as matched by the updated regexes).
        assert_eq!(
            resolve_clickable_target("Documents/test", cwd, &env, &host_root),
            Some((PathBuf::from("/project/Documents/test"), None, false))
        );
        // Real files whose names literally end with `.` or `,` resolve to themselves.
        assert_eq!(
            resolve_clickable_target("note.", cwd, &env, &host_root),
            Some((PathBuf::from("/project/note."), None, false))
        );
        assert_eq!(
            resolve_clickable_target("item,", cwd, &env, &host_root),
            Some((PathBuf::from("/project/item,"), None, false))
        );
        // If a clicked string still carries trailing sentence punctuation, fall back to the real file.
        assert_eq!(
            resolve_clickable_target("Documents/test.", cwd, &env, &host_root),
            Some((PathBuf::from("/project/Documents/test"), None, false))
        );
        assert_eq!(
            resolve_clickable_target("Documents/test,", cwd, &env, &host_root),
            Some((PathBuf::from("/project/Documents/test"), None, false))
        );
        assert_eq!(
            resolve_clickable_target("Documents/test:42.", cwd, &env, &host_root),
            Some((PathBuf::from("/project/Documents/test"), Some(42), false))
        );
        // Directories and `..` traversal resolve as directories.
        assert_eq!(
            resolve_clickable_target("Documents/..", cwd, &env, &host_root),
            Some((PathBuf::from("/project/Documents/.."), None, true))
        );
        // Missing parent path does not silently strip `..`.
        assert_eq!(
            resolve_clickable_target("missing/..", cwd, &env, &host_root),
            None
        );

        let _ = fs::remove_dir_all(&host_root);
    }
}
