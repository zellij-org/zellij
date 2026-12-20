use std::collections::BTreeSet;
use zellij_tile::prelude::remote::{
    ConnectionLine, IncomingToken, NewToken, RemoteCommand, RemoteConnections, RemoteServerInfo,
    RemoteServerStatus, RemoteSessionSummary, Secret,
};
use zellij_tile::prelude::*;

use crate::panel::truncate_plain;

const DIALOG_MAX_WIDTH: usize = 104;
const DIALOG_MIN_WIDTH: usize = 50;
const TOKEN_DIALOG_MAX_WIDTH: usize = 96;
const TOKEN_FORM_WIDTH: usize = 72;
const FORM_WIDTH: usize = 80;
const FORM_LABEL_WIDTH: usize = 14;
const BUTTON_GAP: usize = 2;
const ROW_INDENT: usize = 2;
pub const MANAGE_KEY: &str = "<Ctrl e>";
pub const TITLE: &str = "Remote machines";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSessionRef {
    pub url: String,
    pub session: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedRemoteSession {
    pub key: String,
    pub url: String,
    pub summary: RemoteSessionSummary,
}

fn key_label(label: &str) -> String {
    label.replace('/', "-")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Servers,
    Here,
    Machines,
}

impl Page {
    const ALL: [Page; 3] = [Page::Servers, Page::Here, Page::Machines];
    fn index(&self) -> usize {
        Page::ALL.iter().position(|p| p == self).unwrap_or(0)
    }
    fn description(&self) -> &'static str {
        match self {
            Page::Servers => "Other machines whose sessions and notifications show up here, next to your own. Their sessions appear in the Sessions list as name/session.",
            Page::Here => "Let another machine see and use the sessions on this one: start the web server, make a login token, then paste its connection line on the other machine.",
            Page::Machines => "Machines that logged in here with a login token, and what they are connected to. Revoking a token stops it from working and disconnects everything using it.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Plain,
    Name,
    Dim,
    Good,
    Bad,
    Action,
}

impl Style {
    fn apply(&self, text: Text, range: std::ops::Range<usize>) -> Text {
        match self {
            Style::Plain => text,
            Style::Name => text.color_range(0, range),
            Style::Dim => text.dim_range(range),
            Style::Good => text.success_color_range(range),
            Style::Bad => text.error_color_range(range),
            Style::Action => text.color_range(3, range),
        }
    }
}

enum Line {
    Heading(String),
    Note(String),
    Problem(String),
    Blank,
    Info(String, String),
    Action(usize, String),
    Row(usize, Vec<(String, Style)>),
}

impl Line {
    fn index(&self) -> Option<usize> {
        match self {
            Line::Action(index, _) | Line::Row(index, _) => Some(*index),
            _ => None,
        }
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut current = String::new();
    for word in text.split_whitespace() {
        let needed = if current.is_empty() {
            word.chars().count()
        } else {
            current.chars().count() + 1 + word.chars().count()
        };
        if needed > width && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    WebServer,
    Server(String),
    AddServer,
    Token(String),
    Connection(String, String),
    NewToken(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirm {
    Forget(String),
    Block(String),
    Disconnect(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Address,
    Name,
    Token,
    Submit,
    Test,
    Pause,
    Forget,
    Cancel,
}

impl Field {
    fn is_text(&self) -> bool {
        matches!(self, Field::Address | Field::Name | Field::Token)
    }
    fn label(&self) -> &'static str {
        match self {
            Field::Address => "Address",
            Field::Name => "Name",
            _ => "Login token",
        }
    }
    fn description(&self, editing: bool) -> &'static str {
        match self {
            Field::Address => "The web address of the other machine, shown on its Share this machine page. Pasting a connection line here fills in the whole form.",
            Field::Name => "A short name shown before its sessions, as in name/session. Leave it empty to use the host name.",
            Field::Token if editing => "Only needed to log in again, for example after the old token was revoked. Leave it empty to keep the current login.",
            Field::Token => "A login token made on the other machine. It is kept on this machine only, and works like a password.",
            Field::Submit if editing => "Saves the name, and logs in again if you entered a token.",
            Field::Submit => "Connects to the server, checks its certificate and logs in. Nothing is saved if that fails.",
            Field::Test => "Checks that the address can be reached, without logging in or saving anything.",
            Field::Pause => "Stops or resumes checking this server for sessions and notifications.",
            Field::Forget => "Removes this server and its login from this machine.",
            Field::Cancel => "Closes this without saving.",
        }
    }
}

struct ServerForm {
    editing: Option<String>,
    group: FocusGroup<Field>,
    original_name: String,
    waiting: bool,
    error: Option<String>,
    trust: Option<ConfirmDialog>,
    trust_url: Option<String>,
    expected_fingerprint: Option<String>,
    testing: bool,
    test_message: Option<(bool, String)>,
}

impl ServerForm {
    fn add() -> Self {
        let mut group = FocusGroup::new();
        group.add(
            Field::Address,
            TextInput::empty()
                .placeholder("https://box.lan:8082")
                .accent_brackets(),
        );
        group.add(
            Field::Name,
            TextInput::empty()
                .placeholder("optional, for example work-laptop")
                .accent_brackets(),
        );
        group.add(
            Field::Token,
            TextInput::empty()
                .placeholder("made on the other machine")
                .masked()
                .accent_brackets(),
        );
        group.add(Field::Submit, Button::new("Add").accent_brackets());
        group.add(
            Field::Test,
            Button::new("Test connection").accent_brackets(),
        );
        group.add(Field::Cancel, Button::new("Cancel").accent_brackets());
        group.focus(&Field::Address);
        ServerForm {
            editing: None,
            group,
            original_name: String::new(),
            waiting: false,
            error: None,
            trust: None,
            trust_url: None,
            expected_fingerprint: None,
            testing: false,
            test_message: None,
        }
    }

    fn edit(server: &RemoteServerInfo) -> Self {
        let mut group = FocusGroup::new();
        group.add(
            Field::Name,
            TextInput::new(server.host.name.clone()).accent_brackets(),
        );
        group.add(
            Field::Token,
            TextInput::empty()
                .placeholder("only to log in again")
                .masked()
                .accent_brackets(),
        );
        group.add(Field::Submit, Button::new("Save").accent_brackets());
        group.add(
            Field::Pause,
            Button::new(if server.polling { "Pause" } else { "Resume" }).accent_brackets(),
        );
        group.add(Field::Forget, Button::new("Forget").accent_brackets());
        group.add(Field::Cancel, Button::new("Close").accent_brackets());
        group.focus(&if server.status == RemoteServerStatus::LoginNeeded
            || server.status == RemoteServerStatus::CertificateChanged
        {
            Field::Token
        } else {
            Field::Name
        });
        ServerForm {
            editing: Some(server.host.url.clone()),
            group,
            original_name: server.host.name.clone(),
            waiting: false,
            error: None,
            trust: None,
            trust_url: None,
            expected_fingerprint: None,
            testing: false,
            test_message: None,
        }
    }

    fn text(&self, field: Field) -> String {
        self.group
            .text_input(&field)
            .map(|input| input.get_text().trim().to_owned())
            .unwrap_or_default()
    }

    fn fill_from_line(&mut self, line: ConnectionLine) {
        if let Some(input) = self.group.text_input_mut(&Field::Address) {
            input.set_text(line.url);
        }
        if let Some(input) = self.group.text_input_mut(&Field::Token) {
            input.set_text(line.token);
        }
        self.expected_fingerprint = line.fingerprint;
        self.error = None;
        self.group.focus(&Field::Name);
    }

    fn take_line_from_address(&mut self) {
        let text = self.text(Field::Address);
        if let Some(line) = ConnectionLine::parse(&text) {
            self.fill_from_line(line);
        }
    }

    fn fields(&self) -> Vec<Field> {
        self.group
            .keys()
            .into_iter()
            .filter(|key| key.is_text())
            .collect()
    }

    fn buttons(&self) -> Vec<Field> {
        self.group
            .keys()
            .into_iter()
            .filter(|key| !key.is_text())
            .collect()
    }

    fn focused_text(&self) -> Option<(Field, bool)> {
        let field = self.group.focused_key().copied().filter(|f| f.is_text())?;
        let empty = self
            .group
            .text_input(&field)
            .map(|input| input.get_text().is_empty())
            .unwrap_or(true);
        Some((field, empty))
    }

    fn clear_focused(&mut self) -> bool {
        match self.focused_text() {
            Some((field, false)) => {
                if let Some(input) = self.group.text_input_mut(&field) {
                    input.clear();
                }
                if field == Field::Address {
                    self.expected_fingerprint = None;
                }
                self.error = None;
                self.test_message = None;
                true
            },
            _ => false,
        }
    }

    fn hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.trust.is_some() {
            return vec![
                ("<←→>", "choose"),
                ("<Enter>", "confirm"),
                ("<Esc>", "don't trust"),
            ];
        }
        let mut hints = vec![("<↓↑>", "field")];
        match self.focused_text() {
            Some((field, empty)) => {
                let last = self.fields().last().copied() == Some(field);
                hints.push((
                    "<Enter>",
                    if last {
                        if self.editing.is_some() {
                            "save"
                        } else {
                            "add"
                        }
                    } else {
                        "next field"
                    },
                ));
                hints.push(("<Esc>", if empty { "cancel" } else { "clear" }));
            },
            None => {
                hints.push(("<Enter>", "press"));
                hints.push(("<Esc>", "cancel"));
            },
        }
        hints
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenField {
    Name,
    Create,
    Cancel,
}

struct TokenForm {
    read_only: bool,
    group: FocusGroup<TokenField>,
    waiting: bool,
    notice_before: Option<String>,
    error: Option<String>,
}

impl TokenForm {
    fn new(read_only: bool) -> Self {
        let mut group = FocusGroup::new();
        group.add(
            TokenField::Name,
            TextInput::empty()
                .placeholder("for example work-laptop")
                .accent_brackets(),
        );
        group.add(TokenField::Create, Button::new("Create").accent_brackets());
        group.add(TokenField::Cancel, Button::new("Cancel").accent_brackets());
        group.focus(&TokenField::Name);
        TokenForm {
            read_only,
            group,
            waiting: false,
            notice_before: None,
            error: None,
        }
    }

    fn name(&self) -> String {
        self.group
            .text_input(&TokenField::Name)
            .map(|input| input.get_text().trim().to_owned())
            .unwrap_or_default()
    }

    fn title(&self) -> &'static str {
        if self.read_only {
            "New read-only login token"
        } else {
            "New login token"
        }
    }

    fn explanation(&self) -> &'static str {
        if self.read_only {
            "A read-only token lets another machine watch the sessions you share here (Ctrl s in the Sessions list). It cannot type, and it cannot see sessions you do not share."
        } else {
            "A login token lets another machine log in to this one. It gives full access to this account, like a password: the other machine can open, watch and type into every session here."
        }
    }
}

struct TokenView {
    labels: Vec<&'static str>,
    group: FocusGroup<usize>,
}

impl TokenView {
    fn new(labels: Vec<&'static str>) -> Self {
        let mut group = FocusGroup::new();
        for (index, label) in labels.iter().enumerate() {
            group.add(index, Button::new(*label).accent_brackets());
        }
        group.focus(&0);
        TokenView { labels, group }
    }
}

enum Dialog {
    List,
    Form(ServerForm),
    NewToken(TokenForm),
}

#[derive(Default)]
pub struct Remote {
    pub connections: Option<RemoteConnections>,
    requested: bool,
    dialog: Option<Dialog>,
    selected: usize,
    confirm: Option<(Confirm, ConfirmDialog)>,
    row_lines: Vec<(usize, usize)>,
    seen_outcome: u64,
    trusted: BTreeSet<String>,
    token_view: Option<TokenView>,
    ignored_token: Option<String>,
    copied: Option<String>,
    page: Page,
    menu: Option<SideMenu>,
    menu_focused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogOutcome {
    Kept,
    Closed,
}

impl Remote {
    pub fn request(&mut self) {
        if !self.requested {
            self.requested = true;
            remote_connections(RemoteCommand::Refresh);
        }
    }

    pub fn update(&mut self, connections: RemoteConnections) -> bool {
        if self.connections.as_ref() == Some(&connections) {
            return false;
        }
        let outcome = connections.outcome.clone();
        let pending = connections.pending_trust.clone();
        let tested = connections.test_result.clone();
        self.connections = Some(connections);
        let mut back_to_list = false;
        if let Some(Dialog::Form(form)) = self.dialog.as_mut() {
            if form.waiting {
                if let Some(pending) = pending.filter(|p| !self.trusted.contains(&p.url)) {
                    if form.trust.is_none() {
                        let what = if pending.changed {
                            "The certificate of this server CHANGED since it was added."
                        } else {
                            "This server's certificate is not signed by an authority this machine trusts."
                        };
                        let check = match pending.matches_expected() {
                            Some(true) => "It matches the fingerprint in the connection line you pasted.",
                            _ => "Compare it with the one shown on that machine (Ctrl e in the session manager there, or `zellij web --status`).",
                        };
                        let message = format!(
                            "{}\n\nFingerprint:\n{}\n\n{}",
                            what, pending.fingerprint, check
                        );
                        form.trust = Some(
                            ConfirmDialog::new("Trust this certificate?", message)
                                .buttons(vec!["Trust", "Don't trust"])
                                .selected(1)
                                .opened(),
                        );
                        form.trust_url = Some(pending.url.clone());
                    }
                }
                if let Some(outcome) = outcome.filter(|o| o.id > self.seen_outcome) {
                    self.seen_outcome = outcome.id;
                    form.waiting = false;
                    form.trust = None;
                    if outcome.ok {
                        back_to_list = true;
                    } else {
                        form.error = Some(outcome.message);
                    }
                }
            }
            if form.testing && !back_to_list {
                if let Some(tested) = tested.filter(|t| t.id > self.seen_outcome) {
                    self.seen_outcome = tested.id;
                    form.testing = false;
                    form.error = None;
                    form.test_message = Some((tested.ok, tested.message));
                }
            }
        }
        if let Some(Dialog::NewToken(form)) = self.dialog.as_mut() {
            if form.waiting {
                let connections = self.connections.as_ref();
                let ignored = self.ignored_token.as_ref();
                if connections
                    .and_then(|c| c.new_token.as_ref())
                    .filter(|t| Some(&t.token) != ignored)
                    .is_some()
                {
                    back_to_list = true;
                } else if let Some(notice) = connections
                    .and_then(|c| c.notice.clone())
                    .filter(|notice| Some(notice) != form.notice_before.as_ref())
                {
                    form.waiting = false;
                    form.error = Some(notice);
                }
            }
        }
        if back_to_list {
            self.dialog = Some(Dialog::List);
        }
        let count = self.rows().len();
        if count > 0 && self.selected >= count {
            self.selected = count - 1;
        }
        true
    }

    fn servers(&self) -> &[RemoteServerInfo] {
        self.connections
            .as_ref()
            .map(|c| c.servers.as_slice())
            .unwrap_or(&[])
    }

    fn incoming(&self) -> &[IncomingToken] {
        self.connections
            .as_ref()
            .map(|c| c.incoming.as_slice())
            .unwrap_or(&[])
    }

    pub fn listed_sessions(&self) -> Vec<ListedRemoteSession> {
        let mut used: BTreeSet<String> = BTreeSet::new();
        let mut listed = vec![];
        for server in self
            .servers()
            .iter()
            .filter(|s| s.status == RemoteServerStatus::Online)
        {
            let base = key_label(&server.host.label());
            let mut label = base.clone();
            let mut suffix = 2;
            while used.contains(&label) {
                label = format!("{}-{}", base, suffix);
                suffix += 1;
            }
            used.insert(label.clone());
            for summary in server.sessions.iter() {
                listed.push(ListedRemoteSession {
                    key: format!("{}/{}", label, summary.name),
                    url: server.host.url.clone(),
                    summary: summary.clone(),
                });
            }
        }
        listed
    }

    pub fn servers_needing_attention(&self) -> usize {
        self.servers()
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    RemoteServerStatus::Offline
                        | RemoteServerStatus::LoginNeeded
                        | RemoteServerStatus::CertificateChanged
                )
            })
            .count()
    }

    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn open(&mut self) {
        self.ignored_token = self
            .connections
            .as_ref()
            .and_then(|c| c.new_token.as_ref())
            .map(|t| t.token.clone());
        if self.ignored_token.is_some() {
            remote_connections(RemoteCommand::DismissNewToken);
        }
        self.token_view = None;
        self.copied = None;
        self.open_page(self.page);
        self.menu_focused = true;
    }

    pub fn open_page(&mut self, page: Page) {
        self.dialog = Some(Dialog::List);
        self.confirm = None;
        self.set_page(page);
        self.menu_focused = false;
        remote_connections(RemoteCommand::Refresh);
    }

    fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.selected = 0;
        }
        self.page = page;
        let mut menu = SideMenu::new(Page::ALL.iter().map(|p| self.menu_title(*p)).collect());
        menu.set_selected(page.index());
        self.menu = Some(menu);
    }

    fn menu_title(&self, page: Page) -> String {
        match page {
            Page::Servers if self.servers_needing_attention() > 0 => {
                format!("Remote servers ⚠ {}", self.servers_needing_attention())
            },
            Page::Servers => format!("Remote servers ({})", self.servers().len()),
            Page::Here if self.local_running() => "Share this machine ●".to_owned(),
            Page::Here => "Share this machine".to_owned(),
            Page::Machines => format!("Connected machines ({})", self.incoming().len()),
        }
    }

    fn close(&mut self) {
        self.dialog = None;
        self.confirm = None;
    }

    fn rows(&self) -> Vec<Row> {
        self.rows_of(self.page)
    }

    fn rows_of(&self, page: Page) -> Vec<Row> {
        match page {
            Page::Here => vec![Row::WebServer, Row::NewToken(false), Row::NewToken(true)],
            Page::Servers => {
                let mut rows: Vec<Row> = self
                    .servers()
                    .iter()
                    .map(|s| Row::Server(s.host.url.clone()))
                    .collect();
                rows.push(Row::AddServer);
                rows
            },
            Page::Machines => {
                let mut rows = vec![];
                for token in self.incoming() {
                    rows.push(Row::Token(token.name.clone()));
                    for connection in token.connections.iter() {
                        rows.push(Row::Connection(token.name.clone(), connection.id.clone()));
                    }
                }
                rows
            },
        }
    }

    fn server(&self, url: &str) -> Option<&RemoteServerInfo> {
        self.servers().iter().find(|s| s.host.url == url)
    }

    fn ask(&mut self, confirm: Confirm) {
        let (title, message, button) = match &confirm {
            Confirm::Forget(url) => (
                "Forget this server?",
                format!(
                    "{} and its login will be removed from this machine. Its sessions will no longer be listed here.",
                    self.server(url)
                        .map(|s| s.host.label())
                        .unwrap_or_else(|| url.clone())
                ),
                "Forget",
            ),
            Confirm::Block(name) => (
                "Revoke this token?",
                format!(
                    "The token '{}' will stop working for good. Every machine using it will be disconnected right away, including any session it has open here. To let that machine in again, make a new token.",
                    name
                ),
                "Revoke",
            ),
            Confirm::Disconnect(_) => (
                "Disconnect?",
                "This connection will be closed, including any session it has open here. Its token will keep working, so it can connect again.".to_owned(),
                "Disconnect",
            ),
        };
        let dialog = ConfirmDialog::new(title, message)
            .buttons(vec![button, "Cancel"])
            .selected(1)
            .opened();
        self.confirm = Some((confirm, dialog));
    }

    fn confirmed(&mut self, confirm: Confirm) {
        match confirm {
            Confirm::Forget(url) => {
                remote_connections(RemoteCommand::ForgetServer { url });
                self.dialog = Some(Dialog::List);
            },
            Confirm::Block(name) => remote_connections(RemoteCommand::BlockToken { name }),
            Confirm::Disconnect(id) => {
                remote_connections(RemoteCommand::DisconnectConnection { id })
            },
        }
    }

    fn local_running(&self) -> bool {
        self.connections
            .as_ref()
            .map(|c| c.local_server.running)
            .unwrap_or(false)
    }

    fn activate(&mut self) {
        match self.rows().get(self.selected).cloned() {
            Some(Row::WebServer) => remote_connections(if self.local_running() {
                RemoteCommand::StopWebServer
            } else {
                RemoteCommand::StartWebServer
            }),
            Some(Row::Server(url)) => {
                if let Some(server) = self.server(&url) {
                    self.dialog = Some(Dialog::Form(ServerForm::edit(server)));
                }
            },
            Some(Row::AddServer) => self.dialog = Some(Dialog::Form(ServerForm::add())),
            Some(Row::Token(name)) => self.ask(Confirm::Block(name)),
            Some(Row::Connection(_, id)) => self.ask(Confirm::Disconnect(id)),
            Some(Row::NewToken(read_only)) => {
                self.dialog = Some(Dialog::NewToken(TokenForm::new(read_only)))
            },
            None => {},
        }
    }

    fn remove_selected(&mut self) {
        match self.rows().get(self.selected).cloned() {
            Some(Row::Server(url)) => self.ask(Confirm::Forget(url)),
            Some(Row::Token(name)) => self.ask(Confirm::Block(name)),
            Some(Row::Connection(_, id)) => self.ask(Confirm::Disconnect(id)),
            _ => {},
        }
    }

    fn current_new_token(&self) -> Option<NewToken> {
        self.connections
            .as_ref()
            .and_then(|c| c.new_token.as_ref())
            .filter(|t| Some(&t.token) != self.ignored_token.as_ref())
            .cloned()
    }

    fn shows_new_token(&self) -> bool {
        self.current_new_token().is_some()
    }

    fn connection_line(&self) -> Option<String> {
        let connections = self.connections.as_ref()?;
        let token = self.current_new_token()?;
        let url = connections.local_server.url.clone()?;
        Some(
            ConnectionLine {
                url,
                token: token.token.clone(),
                fingerprint: connections.local_server.fingerprint.clone(),
            }
            .to_line(),
        )
    }

    fn token_buttons(&self) -> Vec<&'static str> {
        if self.connection_line().is_some() {
            vec!["Copy connection line", "Copy token", "Done"]
        } else {
            vec!["Copy token", "Done"]
        }
    }

    fn token_choice(&mut self, index: usize) {
        let label = self.token_buttons().get(index).copied().unwrap_or("Done");
        let token = self.current_new_token().map(|t| t.token);
        match label {
            "Copy connection line" => {
                if let Some(line) = self.connection_line() {
                    copy_to_clipboard(line);
                    self.copied = Some("✓ Copied the connection line".to_owned());
                }
            },
            "Copy token" => {
                if let Some(token) = token {
                    copy_to_clipboard(token);
                    self.copied = Some("✓ Copied the token".to_owned());
                }
            },
            _ => {
                self.copied = None;
                self.token_view = None;
                remote_connections(RemoteCommand::DismissNewToken);
            },
        }
    }

    fn token_view_mut(&mut self) -> &mut TokenView {
        let labels = self.token_buttons();
        if self.token_view.as_ref().map(|view| &view.labels) != Some(&labels) {
            self.token_view = Some(TokenView::new(labels));
        }
        self.token_view.as_mut().expect("the token view exists")
    }

    fn handle_token_view_key(&mut self, key: &KeyWithModifier) {
        let cancel = key.is_key_without_modifier(BareKey::Esc)
            || key.is_key_with_ctrl_modifier(BareKey::Char('c'));
        if cancel {
            self.token_choice(usize::MAX);
            return;
        }
        let view = self.token_view_mut();
        if key.is_key_without_modifier(BareKey::Left) {
            view.group.focus_prev();
            return;
        }
        if key.is_key_without_modifier(BareKey::Right) {
            view.group.focus_next();
            return;
        }
        if let FocusEvent::Element {
            key: index,
            response: UiResponse::Activated,
        } = view.group.handle_key(key)
        {
            self.token_choice(index);
        }
    }

    fn handle_token_form_key(&mut self, key: &KeyWithModifier) {
        let Some(Dialog::NewToken(form)) = self.dialog.as_mut() else {
            return;
        };
        let cancel = key.is_key_without_modifier(BareKey::Esc)
            || key.is_key_with_ctrl_modifier(BareKey::Char('c'));
        let on_name = form.group.focused_key() == Some(&TokenField::Name);
        if cancel {
            if on_name && !form.name().is_empty() {
                if let Some(input) = form.group.text_input_mut(&TokenField::Name) {
                    input.clear();
                }
                form.error = None;
            } else {
                self.dialog = Some(Dialog::List);
            }
            return;
        }
        if key.is_key_without_modifier(BareKey::Down) {
            form.group.focus_next();
            return;
        }
        if key.is_key_without_modifier(BareKey::Up) {
            form.group.focus_prev();
            return;
        }
        if on_name && key.is_key_without_modifier(BareKey::Enter) {
            self.press_token(TokenField::Create);
            return;
        }
        match form.group.handle_key(key) {
            FocusEvent::Element {
                key: field,
                response: UiResponse::Activated,
            } => self.press_token(field),
            FocusEvent::Element {
                response: UiResponse::Changed(_),
                ..
            } => form.error = None,
            _ => {},
        }
    }

    fn press_token(&mut self, field: TokenField) {
        let notice = self.connections.as_ref().and_then(|c| c.notice.clone());
        let Some(Dialog::NewToken(form)) = self.dialog.as_mut() else {
            return;
        };
        match field {
            TokenField::Cancel => self.dialog = Some(Dialog::List),
            TokenField::Create | TokenField::Name if !form.waiting => {
                let name = form.name();
                form.waiting = true;
                form.error = None;
                form.notice_before = notice;
                remote_connections(RemoteCommand::CreateToken {
                    name: if name.is_empty() { None } else { Some(name) },
                    read_only: form.read_only,
                });
            },
            _ => {},
        }
    }

    pub fn handle_key(&mut self, key: &KeyWithModifier) -> DialogOutcome {
        if self.shows_new_token() && matches!(self.dialog, Some(Dialog::List)) {
            self.handle_token_view_key(key);
            return DialogOutcome::Kept;
        }
        if matches!(self.dialog, Some(Dialog::NewToken(_))) {
            self.handle_token_form_key(key);
            return DialogOutcome::Kept;
        }
        if let Some((confirm, dialog)) = self.confirm.as_mut() {
            match dialog.handle_key(key) {
                UiResponse::Submitted(UiValue::Choice { index: 0, .. }) => {
                    let confirm = confirm.clone();
                    self.confirm = None;
                    self.confirmed(confirm);
                },
                UiResponse::Submitted(_) | UiResponse::Cancelled => self.confirm = None,
                _ => {},
            }
            return DialogOutcome::Kept;
        }
        match self.dialog.as_mut() {
            Some(Dialog::List) => self.handle_list_key(key),
            Some(Dialog::Form(_)) => self.handle_form_key(key),
            Some(Dialog::NewToken(_)) => DialogOutcome::Kept,
            None => DialogOutcome::Closed,
        }
    }

    fn move_page(&mut self, delta: isize) {
        let count = Page::ALL.len() as isize;
        let next = (self.page.index() as isize + delta).rem_euclid(count) as usize;
        self.set_page(Page::ALL[next]);
    }

    fn handle_list_key(&mut self, key: &KeyWithModifier) -> DialogOutcome {
        let count = self.rows().len();
        let plain = key.has_no_modifiers();
        match key.bare_key {
            BareKey::Esc if plain => {
                self.close();
                return DialogOutcome::Closed;
            },
            BareKey::Char('c') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                self.close();
                return DialogOutcome::Closed;
            },
            BareKey::Char('e') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                self.close();
                return DialogOutcome::Closed;
            },
            BareKey::Tab if plain => self.move_page(1),
            BareKey::Tab if key.has_only_modifiers(&[KeyModifier::Shift]) => self.move_page(-1),
            _ if self.menu_focused => match key.bare_key {
                BareKey::Up if plain => self.move_page(-1),
                BareKey::Down if plain => self.move_page(1),
                BareKey::Right | BareKey::Enter if plain && count > 0 => self.menu_focused = false,
                _ => {},
            },
            BareKey::Left if plain => self.menu_focused = true,
            BareKey::Down if plain => {
                self.selected = (self.selected + 1).min(count.saturating_sub(1))
            },
            BareKey::Up if plain => self.selected = self.selected.saturating_sub(1),
            BareKey::Enter if plain => self.activate(),
            BareKey::Delete if plain => self.remove_selected(),
            _ => {},
        }
        DialogOutcome::Kept
    }

    fn handle_form_key(&mut self, key: &KeyWithModifier) -> DialogOutcome {
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return DialogOutcome::Kept;
        };
        if let Some(trust) = form.trust.as_mut() {
            let answer = match trust.handle_key(key) {
                UiResponse::Submitted(UiValue::Choice { index, .. }) => Some(index == 0),
                UiResponse::Cancelled => Some(false),
                _ => None,
            };
            if let Some(trust) = answer {
                let url = form.trust_url.take().unwrap_or_default();
                form.trust = None;
                if trust {
                    self.trusted.insert(url.clone());
                }
                remote_connections(RemoteCommand::TrustCertificate { url, trust });
            }
            return DialogOutcome::Kept;
        }
        if key.is_key_without_modifier(BareKey::Esc)
            || key.is_key_with_ctrl_modifier(BareKey::Char('c'))
        {
            if !form.clear_focused() {
                self.dialog = Some(Dialog::List);
            }
            return DialogOutcome::Kept;
        }
        let focused = form.group.focused_key().copied();
        let on_text = focused.map(|f| f.is_text()).unwrap_or(false);
        if key.is_key_without_modifier(BareKey::Down) {
            form.group.focus_next();
            return DialogOutcome::Kept;
        }
        if key.is_key_without_modifier(BareKey::Up) {
            form.group.focus_prev();
            return DialogOutcome::Kept;
        }
        if on_text && key.is_key_without_modifier(BareKey::Enter) {
            let fields = form.fields();
            let position = fields.iter().position(|f| Some(*f) == focused);
            match position {
                Some(position) if position + 1 < fields.len() => {
                    form.group.focus(&fields[position + 1]);
                },
                _ => self.press(Field::Submit),
            }
            return DialogOutcome::Kept;
        }
        match form.group.handle_key(key) {
            FocusEvent::Element {
                key: field,
                response: UiResponse::Activated,
            }
            | FocusEvent::Element {
                key: field,
                response: UiResponse::Submitted(_),
            } => self.press(field),
            _ => {},
        }
        DialogOutcome::Kept
    }

    fn press(&mut self, field: Field) {
        let current_outcome = self
            .connections
            .as_ref()
            .and_then(|c| c.outcome.as_ref())
            .map(|o| o.id)
            .unwrap_or(0);
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return;
        };
        if form.waiting {
            return;
        }
        match (field, form.editing.clone()) {
            (Field::Cancel, _) => self.dialog = Some(Dialog::List),
            (Field::Test, None) => {
                form.take_line_from_address();
                let url = form.text(Field::Address);
                if url.is_empty() {
                    form.error = Some("Enter the address of the server".to_owned());
                    return;
                }
                form.error = None;
                form.test_message = None;
                form.testing = true;
                self.seen_outcome = current_outcome.max(
                    self.connections
                        .as_ref()
                        .and_then(|c| c.test_result.as_ref())
                        .map(|t| t.id)
                        .unwrap_or(0),
                );
                remote_connections(RemoteCommand::TestServer { url });
            },
            (Field::Submit, None) => {
                form.take_line_from_address();
                let url = form.text(Field::Address);
                let token = form.text(Field::Token);
                if url.is_empty() {
                    form.error = Some("Enter the address of the server".to_owned());
                    form.group.focus(&Field::Address);
                    return;
                }
                if token.is_empty() {
                    form.error = Some("Enter the login token".to_owned());
                    form.group.focus(&Field::Token);
                    return;
                }
                form.error = None;
                form.waiting = true;
                self.seen_outcome = current_outcome;
                form.test_message = None;
                remote_connections(RemoteCommand::AddServer {
                    url,
                    name: form.text(Field::Name),
                    token: Secret(token),
                    expected_fingerprint: form.expected_fingerprint.clone(),
                });
            },
            (Field::Submit, Some(url)) => {
                let name = form.text(Field::Name);
                if !name.is_empty() && name != form.original_name {
                    remote_connections(RemoteCommand::RenameServer {
                        url: url.clone(),
                        name: name.clone(),
                    });
                    form.original_name = name;
                }
                let token = form.text(Field::Token);
                if token.is_empty() {
                    self.dialog = Some(Dialog::List);
                    return;
                }
                form.error = None;
                form.waiting = true;
                self.seen_outcome = current_outcome;
                remote_connections(RemoteCommand::LogInAgain {
                    url,
                    token: Secret(token),
                });
            },
            (Field::Pause, Some(url)) => {
                let polling = self.server(&url).map(|s| s.polling).unwrap_or(true);
                remote_connections(RemoteCommand::SetPolling {
                    url,
                    polling: !polling,
                });
                self.dialog = Some(Dialog::List);
            },
            (Field::Forget, Some(url)) => self.ask(Confirm::Forget(url)),
            _ => {},
        }
    }

    pub fn paste(&mut self, text: &str) -> bool {
        if let Some(Dialog::NewToken(form)) = self.dialog.as_mut() {
            let Some(input) = form.group.text_input_mut(&TokenField::Name) else {
                return false;
            };
            for c in text.trim().chars().filter(|c| !c.is_control()) {
                input.insert_char(c);
            }
            return true;
        }
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return false;
        };
        if form.trust.is_some() || self.confirm.is_some() {
            return false;
        }
        let Some(field) = form.group.focused_key().copied() else {
            return false;
        };
        if let Some(line) = ConnectionLine::parse(text).filter(|_| form.editing.is_none()) {
            form.fill_from_line(line);
            return true;
        }
        let Some(input) = form.group.text_input_mut(&field) else {
            return false;
        };
        for c in text.trim().chars().filter(|c| !c.is_control()) {
            input.insert_char(c);
        }
        true
    }

    pub fn handle_mouse(&mut self, mouse: Mouse) -> DialogOutcome {
        if self.shows_new_token() && matches!(self.dialog, Some(Dialog::List)) {
            if let FocusEvent::Element {
                key: index,
                response: UiResponse::Activated,
            } = self.token_view_mut().group.handle_mouse(mouse)
            {
                self.token_choice(index);
            }
            return DialogOutcome::Kept;
        }
        if let Some(Dialog::NewToken(form)) = self.dialog.as_mut() {
            if let FocusEvent::Element {
                key: field,
                response: UiResponse::Activated,
            } = form.group.handle_mouse(mouse)
            {
                self.press_token(field);
            }
            return DialogOutcome::Kept;
        }
        if let Some((confirm, dialog)) = self.confirm.as_mut() {
            match dialog.handle_mouse(mouse) {
                UiResponse::Submitted(UiValue::Choice { index: 0, .. }) => {
                    let confirm = confirm.clone();
                    self.confirm = None;
                    self.confirmed(confirm);
                },
                UiResponse::Submitted(_) => self.confirm = None,
                _ => {},
            }
            return DialogOutcome::Kept;
        }
        match self.dialog.as_mut() {
            Some(Dialog::List) => match mouse {
                Mouse::LeftClick(line, column)
                    if self
                        .menu
                        .as_ref()
                        .and_then(|menu| menu.item_at(line, column))
                        .is_some() =>
                {
                    if let Some(index) = self.menu.as_ref().and_then(|m| m.item_at(line, column)) {
                        self.set_page(Page::ALL[index.min(Page::ALL.len() - 1)]);
                        self.menu_focused = false;
                    }
                },
                Mouse::LeftClick(line, _) => {
                    self.menu_focused = false;
                    if let Some((_, row)) = self
                        .row_lines
                        .iter()
                        .find(|(y, _)| line >= 0 && *y == line as usize)
                        .copied()
                    {
                        if row == self.selected {
                            self.activate();
                        } else {
                            self.selected = row;
                        }
                    }
                },
                Mouse::ScrollDown(_) => {
                    self.selected = (self.selected + 1).min(self.rows().len().saturating_sub(1))
                },
                Mouse::ScrollUp(_) => self.selected = self.selected.saturating_sub(1),
                _ => {},
            },
            Some(Dialog::Form(form)) => {
                if let Some(trust) = form.trust.as_mut() {
                    let answer = match trust.handle_mouse(mouse) {
                        UiResponse::Submitted(UiValue::Choice { index, .. }) => Some(index == 0),
                        _ => None,
                    };
                    if let Some(trust) = answer {
                        let url = form.trust_url.take().unwrap_or_default();
                        form.trust = None;
                        if trust {
                            self.trusted.insert(url.clone());
                        }
                        remote_connections(RemoteCommand::TrustCertificate { url, trust });
                    }
                    return DialogOutcome::Kept;
                }
                if let FocusEvent::Element {
                    key: field,
                    response: UiResponse::Activated,
                } = form.group.handle_mouse(mouse)
                {
                    self.press(field);
                }
            },
            Some(Dialog::NewToken(_)) => {},
            None => return DialogOutcome::Closed,
        }
        DialogOutcome::Kept
    }

    pub fn render(&mut self, rows: usize, cols: usize) {
        let new_token = self.current_new_token();
        if new_token.is_none() {
            self.token_view = None;
            self.copied = None;
        }
        match (self.dialog.as_ref(), new_token) {
            (Some(Dialog::List), Some(token)) => self.render_token_view(&token, rows, cols),
            (Some(Dialog::List), None) => self.render_list(rows, cols),
            (Some(Dialog::Form(_)), _) => self.render_form(rows, cols),
            (Some(Dialog::NewToken(_)), _) => self.render_token_form(rows, cols),
            (None, _) => return,
        }
        if let Some((_, dialog)) = self.confirm.as_mut() {
            dialog.render_centered(rows, cols);
        }
    }

    fn render_token_form(&mut self, rows: usize, cols: usize) {
        let Some(Dialog::NewToken(form)) = self.dialog.as_mut() else {
            return;
        };
        let width = TOKEN_FORM_WIDTH
            .min(cols.saturating_sub(2))
            .max(30.min(cols));
        let inner = width.saturating_sub(4);
        let value_width = inner.saturating_sub(FORM_LABEL_WIDTH);
        let explanation = wrap(form.explanation(), inner);
        let name_help = wrap(
            "So you can tell tokens apart on the Connected machines page, for example the name of the other machine. Leave it empty for an automatic name.",
            value_width,
        );
        let height = (explanation.len() + name_help.len() + 10).min(rows.saturating_sub(1));
        let x = cols.saturating_sub(width) / 2;
        let y = rows.saturating_sub(height) / 2;
        render_frame(form.title(), x, y, width, height);
        form.group.clear_areas();
        let mut row = y + 2;
        for line in explanation {
            print_text_with_coordinates(Text::from(line.as_str()), x + 2, row, Some(inner), None);
            row += 1;
        }
        row += 1;
        let focused = form.group.focused_key().copied();
        let label = Text::from("Name");
        let label = if focused == Some(TokenField::Name) {
            label.color_all(0)
        } else {
            label
        };
        print_text_with_coordinates(label, x + 2, row, None, None);
        if let Some(input) = form.group.text_input_mut(&TokenField::Name) {
            input.set_show_cursor(focused == Some(TokenField::Name));
            input.render(x + 2 + FORM_LABEL_WIDTH, row, value_width);
        }
        row += 1;
        for line in name_help {
            print_text_with_coordinates(
                Text::from(line.as_str()).dim_all().italic_all(),
                x + 2 + FORM_LABEL_WIDTH,
                row,
                Some(value_width),
                None,
            );
            row += 1;
        }
        let hints_y = y + height.saturating_sub(2);
        let button_y = hints_y.saturating_sub(2);
        let status_y = button_y.saturating_sub(2);
        let status = if let Some(error) = form.error.as_ref() {
            Some(Text::from(truncate_plain(error, inner).as_str()).error_color_all())
        } else if form.waiting {
            Some(Text::from("Creating…").color_all(3))
        } else {
            None
        };
        if let Some(status) = status {
            print_text_with_coordinates(status, x + 2, status_y, Some(inner), None);
        }
        let buttons = [TokenField::Create, TokenField::Cancel];
        render_buttons(&mut form.group, &buttons, x + 2, button_y, inner);
        let hints: Vec<(&str, &str)> = match focused {
            Some(TokenField::Name) => vec![
                ("<Enter>", "create"),
                ("<↓↑>", "field"),
                (
                    "<Esc>",
                    if form.name().is_empty() {
                        "cancel"
                    } else {
                        "clear"
                    },
                ),
            ],
            _ => vec![("<Enter>", "press"), ("<↓↑>", "field"), ("<Esc>", "cancel")],
        };
        print_text_with_coordinates(key_hints(&hints, inner), x + 2, hints_y, Some(inner), None);
    }

    fn render_token_view(&mut self, token: &NewToken, rows: usize, cols: usize) {
        let line = self.connection_line();
        let copied = self.copied.clone();
        let width = TOKEN_DIALOG_MAX_WIDTH
            .min(cols.saturating_sub(2))
            .max(30.min(cols));
        let inner = width.saturating_sub(4);
        let warning = if token.read_only {
            "Shown only once. It can watch the sessions you share."
        } else {
            "Shown only once. It gives full access to this account, like a password."
        };
        let mut body: Vec<Text> = vec![];
        for part in wrap(warning, inner) {
            body.push(Text::from(part.as_str()).error_color_all());
        }
        body.push(Text::from(""));
        match line.as_ref() {
            Some(line) => {
                body.push(Text::from("Connection line").color_all(2));
                for part in wrap(
                    "On the other machine, open the session manager, press Ctrl e for Remote machines, choose Add a server and paste this into Address. It holds the address, the token and the certificate fingerprint.",
                    inner,
                ) {
                    body.push(Text::from(part.as_str()).dim_all());
                }
                body.push(Text::from(""));
                for part in chunk(line, inner.saturating_sub(2)) {
                    let shown = pad_to(&format!(" {}", part), inner);
                    body.push(Text::from(shown.as_str()).color_all(3).selected());
                }
            },
            None => {
                for part in wrap(
                    "Start the web server on the Share this machine page to also get a connection line, which fills in everything on the other machine.",
                    inner,
                ) {
                    body.push(Text::from(part.as_str()).dim_all().italic_all());
                }
            },
        }
        body.push(Text::from(""));
        body.push(Text::from("Token only").color_all(2));
        for (label, value) in [
            ("Name", token.name.as_str()),
            ("Token", token.token.as_str()),
        ] {
            let shown = truncate_plain(
                &format!("{:<w$}{}", label, value, w = FORM_LABEL_WIDTH),
                inner,
            );
            body.push(Text::from(shown.as_str()).dim_range(0..label.chars().count()));
        }
        let height = (body.len() + 8).min(rows.saturating_sub(1));
        let x = cols.saturating_sub(width) / 2;
        let y = rows.saturating_sub(height) / 2;
        let title = if token.read_only {
            "Read-only login token created"
        } else {
            "Login token created"
        };
        render_frame(title, x, y, width, height);
        let hints_y = y + height.saturating_sub(2);
        let button_y = hints_y.saturating_sub(2);
        let status_y = button_y.saturating_sub(1);
        for (offset, text) in body.into_iter().enumerate() {
            let row = y + 2 + offset;
            if row >= status_y {
                break;
            }
            print_text_with_coordinates(text, x + 2, row, Some(inner), None);
        }
        if let Some(copied) = copied {
            print_text_with_coordinates(
                Text::from(copied.as_str()).success_color_all(),
                x + 2,
                status_y,
                Some(inner),
                None,
            );
        }
        let view = self.token_view_mut();
        view.group.clear_areas();
        let buttons: Vec<usize> = (0..view.labels.len()).collect();
        render_buttons(&mut view.group, &buttons, x + 2, button_y, inner);
        print_text_with_coordinates(
            key_hints(
                &[("<←→>", "choose"), ("<Enter>", "press"), ("<Esc>", "done")],
                inner,
            ),
            x + 2,
            hints_y,
            Some(inner),
            None,
        );
    }

    fn page_lines(&self, page: Page) -> Vec<Line> {
        let rows = self.rows_of(page);
        let index_of = |wanted: &Row| rows.iter().position(|row| row == wanted);
        let mut lines = vec![];
        match page {
            Page::Here => {
                let local = self
                    .connections
                    .as_ref()
                    .map(|c| c.local_server.clone())
                    .unwrap_or_default();
                lines.push(Line::Heading("Web server".to_owned()));
                let (state, style, action) = if local.running {
                    ("● running", Style::Good, "Stop")
                } else {
                    ("○ stopped", Style::Dim, "Start")
                };
                if let Some(index) = index_of(&Row::WebServer) {
                    lines.push(Line::Row(
                        index,
                        vec![
                            ("Status".to_owned(), Style::Name),
                            (state.to_owned(), style),
                            (format!("[ {} ]", action), Style::Action),
                        ],
                    ));
                }
                if let Some(url) = local.url.as_ref() {
                    lines.push(Line::Info("Address".to_owned(), url.clone()));
                }
                if let Some(fingerprint) = local.fingerprint.as_ref() {
                    lines.push(Line::Info("Certificate".to_owned(), fingerprint.clone()));
                }
                if local.running && local.loopback_only {
                    lines.push(Line::Blank);
                    lines.push(Line::Note(
                        "Only this machine can reach it. To let other machines in, set web_server_ip \"0.0.0.0\" and a certificate (web_server_cert, web_server_key) in the config."
                            .to_owned(),
                    ));
                }
                lines.push(Line::Blank);
                lines.push(Line::Heading("Login tokens".to_owned()));
                if let Some(index) = index_of(&Row::NewToken(false)) {
                    lines.push(Line::Action(index, "+ New login token".to_owned()));
                }
                if let Some(index) = index_of(&Row::NewToken(true)) {
                    lines.push(Line::Action(
                        index,
                        "+ New read-only login token".to_owned(),
                    ));
                }
            },
            Page::Servers => {
                lines.push(Line::Heading("Servers".to_owned()));
                for server in self.servers() {
                    let (status, style) = match server.status {
                        RemoteServerStatus::Online if server.read_only => {
                            ("● online, read-only".to_owned(), Style::Good)
                        },
                        RemoteServerStatus::Online => ("● online".to_owned(), Style::Good),
                        RemoteServerStatus::Connecting | RemoteServerStatus::Paused => {
                            (format!("○ {}", server.status.label()), Style::Dim)
                        },
                        _ => (format!("⚠ {}", server.status.label()), Style::Bad),
                    };
                    let sessions = match server.sessions.len() {
                        _ if server.status != RemoteServerStatus::Online => String::new(),
                        1 => "1 session".to_owned(),
                        count => format!("{} sessions", count),
                    };
                    let mut url = server.host.url.clone();
                    if server.insecure {
                        url.push_str("  (not secure)");
                    }
                    if let Some(index) = index_of(&Row::Server(server.host.url.clone())) {
                        lines.push(Line::Row(
                            index,
                            vec![
                                (server.host.label(), Style::Name),
                                (status, style),
                                (sessions, Style::Plain),
                                (url, Style::Dim),
                            ],
                        ));
                    }
                    if let Some(error) = server.last_error.as_ref() {
                        lines.push(Line::Problem(error.clone()));
                    }
                }
                if self.servers().is_empty() {
                    lines.push(Line::Note("None yet.".to_owned()));
                }
                lines.push(Line::Blank);
                if let Some(index) = index_of(&Row::AddServer) {
                    lines.push(Line::Action(index, "+ Add a server…".to_owned()));
                }
            },
            Page::Machines => {
                if self.connections.as_ref().map(|c| c.web_server_running) == Some(false) {
                    lines.push(Line::Note(
                        "This machine's web server is not running, so nobody can connect right now."
                            .to_owned(),
                    ));
                    lines.push(Line::Blank);
                }
                lines.push(Line::Heading("Login tokens".to_owned()));
                for token in self.incoming() {
                    let seen = token
                        .last_seen
                        .as_ref()
                        .map(|seen| format!("last seen {} UTC", seen))
                        .unwrap_or_else(|| "never used".to_owned());
                    let connected = match token.connections.len() {
                        0 => "not connected".to_owned(),
                        1 => "1 connection".to_owned(),
                        count => format!("{} connections", count),
                    };
                    if let Some(index) = index_of(&Row::Token(token.name.clone())) {
                        lines.push(Line::Row(
                            index,
                            vec![
                                (token.name.clone(), Style::Name),
                                (
                                    if token.read_only {
                                        "read-only"
                                    } else {
                                        "full access"
                                    }
                                    .to_owned(),
                                    Style::Plain,
                                ),
                                (connected, Style::Plain),
                                (seen, Style::Dim),
                            ],
                        ));
                    }
                    for connection in token.connections.iter() {
                        let address = if connection.address.is_empty() {
                            "unknown address".to_owned()
                        } else {
                            connection.address.clone()
                        };
                        let what = match connection.session.as_ref() {
                            Some(session) => format!("{} in {}", connection.kind, session),
                            None => connection.kind.clone(),
                        };
                        if let Some(index) =
                            index_of(&Row::Connection(token.name.clone(), connection.id.clone()))
                        {
                            lines.push(Line::Row(
                                index,
                                vec![
                                    (format!("  └ {}", address), Style::Plain),
                                    (what, Style::Dim),
                                ],
                            ));
                        }
                    }
                }
                if self.incoming().is_empty() {
                    lines.push(Line::Note(
                        "None yet. Make one on the Share this machine page.".to_owned(),
                    ));
                }
            },
        }
        lines
    }

    fn row_description(&self, row: &Row) -> String {
        match row {
            Row::WebServer if self.local_running() => {
                "Other machines connect to the address below. Enter stops the web server and closes every connection.".to_owned()
            },
            Row::WebServer => {
                "Enter starts the web server so other machines can connect. To start it with every session, set web_server true in the config.".to_owned()
            },
            Row::NewToken(false) => {
                "Makes a token with full access to this account, like a password. Give it to the other machine; it is shown only once.".to_owned()
            },
            Row::NewToken(true) => {
                "Makes a token that can only watch sessions you share (Ctrl s in the Sessions list). It is shown only once.".to_owned()
            },
            Row::Server(url) => match self.server(url) {
                Some(server) if server.status == RemoteServerStatus::Online => format!(
                    "Its sessions are in the Sessions list as {}/<session>. Enter to rename it, log in again or pause it.",
                    key_label(&server.host.label())
                ),
                Some(server) if server.status == RemoteServerStatus::LoginNeeded => {
                    "Its login stopped working. Enter to log in again with a new token.".to_owned()
                },
                _ => "Enter to see its details, rename it, log in again or pause it.".to_owned(),
            },
            Row::AddServer => {
                "Connect to another machine running the Zellij web server. You need a connection line or login token made on that machine.".to_owned()
            },
            Row::Token(_) => {
                "Enter revokes this token: it will stop working, and every machine using it will be disconnected, including open sessions.".to_owned()
            },
            Row::Connection(..) => {
                "Enter closes this connection. Its token keeps working, so it can connect again.".to_owned()
            },
        }
    }

    fn row_hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.menu_focused {
            return vec![("<↓↑>", "page"), ("<→>", "open"), ("<Esc>", "close")];
        }
        let mut hints = vec![("<↓↑>", "select")];
        match self.rows().get(self.selected) {
            Some(Row::WebServer) if self.local_running() => hints.push(("<Enter>", "stop")),
            Some(Row::WebServer) => hints.push(("<Enter>", "start")),
            Some(Row::NewToken(_)) => hints.push(("<Enter>", "make token")),
            Some(Row::Server(_)) => {
                hints.push(("<Enter>", "open"));
                hints.push(("<Del>", "forget"));
            },
            Some(Row::AddServer) => hints.push(("<Enter>", "add")),
            Some(Row::Token(_)) => {
                hints.push(("<Enter>", "revoke"));
                hints.push(("<Del>", "revoke"));
            },
            Some(Row::Connection(..)) => hints.push(("<Enter>", "disconnect")),
            None => {},
        }
        hints.push(("<Tab>", "next page"));
        hints.push(("<←>", "pages"));
        hints.push(("<Esc>", "close"));
        hints
    }

    fn lines_height(lines: &[Line], width: usize) -> usize {
        lines
            .iter()
            .map(|line| match line {
                Line::Note(text) | Line::Problem(text) => {
                    wrap(text, width.saturating_sub(ROW_INDENT)).len().max(1)
                },
                _ => 1,
            })
            .sum()
    }

    fn render_list(&mut self, rows: usize, cols: usize) {
        let titles: Vec<String> = Page::ALL.iter().map(|p| self.menu_title(*p)).collect();
        let width = DIALOG_MAX_WIDTH
            .min(cols.saturating_sub(2))
            .max(DIALOG_MIN_WIDTH.min(cols));
        let menu_width = titles
            .iter()
            .map(|t| t.chars().count() + 4)
            .max()
            .unwrap_or(16)
            .max(16)
            .min(width / 3);
        let content_offset = 2 + menu_width + 2;
        let content_width = width.saturating_sub(content_offset + 2);
        let body = Page::ALL
            .iter()
            .map(|page| {
                wrap(page.description(), content_width).len()
                    + 1
                    + Self::lines_height(&self.page_lines(*page), content_width)
            })
            .max()
            .unwrap_or(0)
            .max(Page::ALL.len());
        let height = (body + 9).min(rows.saturating_sub(1)).max(12.min(rows));
        let x = cols.saturating_sub(width) / 2;
        let y = rows.saturating_sub(height) / 2;
        render_frame(TITLE, x, y, width, height);
        let inner = width.saturating_sub(4);
        let hints_y = y + height.saturating_sub(2);
        let description_y = hints_y.saturating_sub(3);
        let notice_y = description_y.saturating_sub(1);
        let body_top = y + 2;
        let body_end = notice_y.saturating_sub(1);

        let mut menu = self
            .menu
            .take()
            .unwrap_or_else(|| SideMenu::new(titles.clone()));
        menu.set_items(titles);
        menu.set_selected(self.page.index());
        menu.set_focused(self.menu_focused);
        menu.render(
            x + 2,
            body_top,
            menu_width,
            body_end.saturating_sub(body_top),
        );
        self.menu = Some(menu);

        let cx = x + content_offset;
        let mut row_y = body_top;
        for line in wrap(self.page.description(), content_width) {
            print_text_with_coordinates(
                Text::from(line.as_str()),
                cx,
                row_y,
                Some(content_width),
                None,
            );
            row_y += 1;
        }
        row_y += 1;

        let lines = self.page_lines(self.page);
        let mut widths: Vec<usize> = vec![];
        let mut info_width = 0;
        for line in lines.iter() {
            match line {
                Line::Row(_, cells) => {
                    for (column, (text, _)) in cells.iter().enumerate() {
                        if widths.len() <= column {
                            widths.push(0);
                        }
                        widths[column] = widths[column].max(text.chars().count());
                    }
                },
                Line::Info(label, _) => info_width = info_width.max(label.chars().count()),
                _ => {},
            }
        }
        if let Some(first) = widths.first_mut() {
            *first = (*first).max(info_width);
            info_width = *first;
        }
        let selected_line = lines
            .iter()
            .position(|line| line.index() == Some(self.selected));
        let room = body_end.saturating_sub(row_y);
        let skip = selected_line
            .map(|line| line.saturating_sub(room.saturating_sub(1)))
            .unwrap_or(0);
        self.row_lines.clear();
        let indent = " ".repeat(ROW_INDENT);
        for line in lines.into_iter().skip(skip) {
            if row_y >= body_end {
                break;
            }
            let selected =
                line.index().is_some() && line.index() == Some(self.selected) && !self.menu_focused;
            match line {
                Line::Blank => row_y += 1,
                Line::Heading(title) => {
                    print_text_with_coordinates(
                        Text::from(title.as_str()).color_all(2),
                        cx,
                        row_y,
                        Some(content_width),
                        None,
                    );
                    row_y += 1;
                },
                Line::Note(text) => {
                    row_y = print_wrapped(&text, false, cx, row_y, body_end, content_width)
                },
                Line::Problem(text) => {
                    row_y = print_wrapped(&text, true, cx, row_y, body_end, content_width)
                },
                Line::Info(label, value) => {
                    let shown = truncate_plain(
                        &format!("{}{:<w$}{}{}", indent, label, gap(), value, w = info_width),
                        content_width,
                    );
                    let label_end = ROW_INDENT + label.chars().count();
                    print_text_with_coordinates(
                        Text::from(shown.as_str()).dim_range(ROW_INDENT..label_end),
                        cx,
                        row_y,
                        Some(content_width),
                        None,
                    );
                    row_y += 1;
                },
                Line::Action(index, label) => {
                    let shown = pad_to(&format!("{}{}", indent, label), content_width);
                    let mut styled = Text::from(shown.as_str())
                        .color_range(3, ROW_INDENT..ROW_INDENT + label.chars().count());
                    if selected {
                        styled = styled.selected();
                    }
                    print_text_with_coordinates(styled, cx, row_y, Some(content_width), None);
                    self.row_lines.push((row_y, index));
                    row_y += 1;
                },
                Line::Row(index, cells) => {
                    let mut text = indent.clone();
                    let mut ranges = vec![];
                    let last = cells.len().saturating_sub(1);
                    for (column, (cell, style)) in cells.iter().enumerate() {
                        if column > 0 {
                            text.push_str(gap());
                        }
                        let start = text.chars().count();
                        text.push_str(cell);
                        ranges.push((start..text.chars().count(), *style));
                        if column < last {
                            let pad = widths.get(column).copied().unwrap_or(0);
                            text.push_str(&" ".repeat(pad.saturating_sub(cell.chars().count())));
                        }
                    }
                    let shown = pad_to(&text, content_width);
                    let mut styled = Text::from(shown.as_str());
                    for (range, style) in ranges {
                        styled = style.apply(styled, range);
                    }
                    if selected {
                        styled = styled.selected();
                    }
                    print_text_with_coordinates(styled, cx, row_y, Some(content_width), None);
                    self.row_lines.push((row_y, index));
                    row_y += 1;
                },
            }
        }

        if let Some(notice) = self.connections.as_ref().and_then(|c| c.notice.clone()) {
            print_text_with_coordinates(
                Text::from(truncate_plain(&notice, inner).as_str()).color_all(3),
                x + 2,
                notice_y,
                Some(inner),
                None,
            );
        }
        let description = if self.menu_focused {
            self.page.description().to_owned()
        } else {
            self.rows()
                .get(self.selected)
                .map(|row| self.row_description(row))
                .unwrap_or_default()
        };
        render_description(&description, x + 2, description_y, inner);
        print_text_with_coordinates(
            key_hints(&self.row_hints(), inner),
            x + 2,
            hints_y,
            Some(inner),
            None,
        );
    }

    fn render_form(&mut self, rows: usize, cols: usize) {
        let editing_server = match self.dialog.as_ref() {
            Some(Dialog::Form(form)) => form
                .editing
                .clone()
                .and_then(|url| self.server(&url).cloned()),
            _ => None,
        };
        let busy_notice = self.connections.as_ref().and_then(|c| c.notice.clone());
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return;
        };
        let width = FORM_WIDTH.min(cols.saturating_sub(2)).max(30.min(cols));
        let inner = width.saturating_sub(4);
        let value_width = inner.saturating_sub(FORM_LABEL_WIDTH);
        let mut info: Vec<(String, String, Option<String>)> = vec![];
        let mut intro: Option<&str> = None;
        if let Some(server) = editing_server.as_ref() {
            info.push(("Address".to_owned(), server.host.url.clone(), None));
            info.push(("Status".to_owned(), server.status.label().to_owned(), None));
            if let Some(fingerprint) = server.fingerprint.as_ref() {
                info.push((
                    "Certificate".to_owned(),
                    fingerprint.clone(),
                    Some("Remembered when the server was added. If the server ever presents a different one, Zellij stops and asks you.".to_owned()),
                ));
            }
            if let Some(error) = server.last_error.as_ref() {
                info.push(("Problem".to_owned(), error.clone(), None));
            }
        } else {
            intro = Some("On the other machine, open the session manager, press Ctrl e for Remote machines, go to Share this machine and make a login token. Paste its connection line into Address to fill in everything.");
        }
        if let Some(expected) = form.expected_fingerprint.as_ref() {
            info.push((
                "Certificate".to_owned(),
                expected.clone(),
                Some("Fingerprint from the connection line. When connecting, the server must present this exact certificate, otherwise nothing is saved.".to_owned()),
            ));
        }
        let intro_lines = intro.map(|text| wrap(text, inner)).unwrap_or_default();
        let info_height: usize = info
            .iter()
            .map(|(_, _, note)| {
                1 + note
                    .as_ref()
                    .map(|note| wrap(note, value_width).len())
                    .unwrap_or(0)
            })
            .sum();
        let fields = form.fields();
        let buttons = form.buttons();
        let intro_height = if intro_lines.is_empty() {
            0
        } else {
            intro_lines.len() + 1
        };
        let info_block = if info.is_empty() { 0 } else { info_height + 1 };
        let height = (intro_height + fields.len() + info_block + 11)
            .min(rows.saturating_sub(1))
            .max(10.min(rows));
        let x = cols.saturating_sub(width) / 2;
        let y = rows.saturating_sub(height) / 2;
        let title = match editing_server.as_ref() {
            Some(server) => format!("Remote server: {}", server.host.label()),
            None => "Add a remote server".to_owned(),
        };
        render_frame(&title, x, y, width, height);
        form.group.clear_areas();
        let mut row = y + 2;
        for line in intro_lines.iter() {
            print_text_with_coordinates(
                Text::from(line.as_str()).dim_all(),
                x + 2,
                row,
                Some(inner),
                None,
            );
            row += 1;
        }
        if !intro_lines.is_empty() {
            row += 1;
        }
        let focused = form.group.focused_key().copied();
        let info_first = editing_server.is_some();
        let render_info = |row: &mut usize| {
            for (label, value, note) in info.iter() {
                let shown = truncate_plain(
                    &format!("{:<w$}{}", label, value, w = FORM_LABEL_WIDTH),
                    inner,
                );
                print_text_with_coordinates(
                    Text::from(shown.as_str()).dim_range(0..label.chars().count()),
                    x + 2,
                    *row,
                    Some(inner),
                    None,
                );
                *row += 1;
                if let Some(note) = note {
                    for part in wrap(note, value_width) {
                        print_text_with_coordinates(
                            Text::from(part.as_str()).dim_all(),
                            x + 2 + FORM_LABEL_WIDTH,
                            *row,
                            Some(value_width),
                            None,
                        );
                        *row += 1;
                    }
                }
            }
        };
        if info_first && !info.is_empty() {
            render_info(&mut row);
            row += 1;
        }
        for field in fields.iter() {
            let label = field.label();
            let label_text = Text::from(label);
            let label_text = if focused == Some(*field) {
                label_text.color_all(0)
            } else {
                label_text
            };
            print_text_with_coordinates(label_text, x + 2, row, None, None);
            if let Some(input) = form.group.text_input_mut(field) {
                input.set_show_cursor(focused == Some(*field));
                input.render(x + 2 + FORM_LABEL_WIDTH, row, value_width);
            }
            row += 1;
        }
        if !info_first && !info.is_empty() {
            render_info(&mut row);
        }
        let hints_y = y + height.saturating_sub(2);
        let button_y = hints_y.saturating_sub(2);
        let status_y = button_y.saturating_sub(2);
        let description_y = status_y.saturating_sub(2);
        let description = focused
            .map(|field| field.description(form.editing.is_some()))
            .unwrap_or_default();
        render_description(description, x + 2, description_y, inner);
        let status = if let Some(error) = form.error.as_ref() {
            Some(Text::from(truncate_plain(error, inner).as_str()).error_color_all())
        } else if form.testing {
            Some(Text::from("Testing…").dim_all())
        } else if let Some((ok, message)) = form.test_message.as_ref() {
            let text = Text::from(truncate_plain(message, inner).as_str());
            Some(if *ok {
                text.success_color_all()
            } else {
                text.error_color_all()
            })
        } else if form.waiting {
            Some(
                Text::from(
                    truncate_plain(&busy_notice.unwrap_or_else(|| "Working…".to_owned()), inner)
                        .as_str(),
                )
                .color_all(3),
            )
        } else {
            None
        };
        if let Some(status) = status {
            print_text_with_coordinates(status, x + 2, status_y, Some(inner), None);
        }
        let total: usize = buttons
            .iter()
            .filter_map(|field| form.group.button(field).map(|b| b.natural_width()))
            .sum::<usize>()
            + BUTTON_GAP * buttons.len().saturating_sub(1);
        let mut button_x = x + 2 + inner.saturating_sub(total) / 2;
        for field in buttons {
            if let Some(button) = form.group.button_mut(&field) {
                let button_width = button.natural_width();
                button.render(button_x, button_y);
                button_x += button_width + BUTTON_GAP;
            }
        }
        let hints = form.hints();
        print_text_with_coordinates(key_hints(&hints, inner), x + 2, hints_y, Some(inner), None);
        if let Some(trust) = form.trust.as_mut() {
            trust.render_centered(rows, cols);
        }
    }

    pub fn handle_timer(&mut self) -> bool {
        let view = self
            .token_view
            .as_mut()
            .map(|view| view.group.handle_timer())
            .unwrap_or(false);
        let dialog = match self.dialog.as_mut() {
            Some(Dialog::Form(form)) => form.group.handle_timer(),
            Some(Dialog::NewToken(form)) => form.group.handle_timer(),
            _ => false,
        };
        view || dialog
    }

    pub fn tab_entry(&self) -> Vec<(String, bool)> {
        let problems = self.servers_needing_attention();
        let count = self.servers().len();
        let key = "Ctrl e";
        if problems > 0 {
            return vec![
                (
                    format!(
                        "⚠ Remote machines: {} need{} attention  {}",
                        problems,
                        if problems == 1 { "s" } else { "" },
                        key
                    ),
                    true,
                ),
                (format!("⚠ Remote machines  {}", key), true),
                (format!("⚠ Remote ({})", problems), true),
            ];
        }
        if count == 0 {
            return vec![
                (format!("+ Connect another machine  {}", key), false),
                (format!("Remote machines  {}", key), false),
                ("Remote".to_owned(), false),
            ];
        }
        vec![
            (format!("Remote machines ({})  {}", count, key), false),
            (format!("Remote ({})  {}", count, key), false),
            (format!("Remote ({})", count), false),
        ]
    }
}

fn print_wrapped(
    text: &str,
    problem: bool,
    x: usize,
    mut y: usize,
    end: usize,
    width: usize,
) -> usize {
    let indent = " ".repeat(ROW_INDENT);
    for part in wrap(text, width.saturating_sub(ROW_INDENT)) {
        if y >= end {
            break;
        }
        let shown = format!("{}{}", indent, part);
        let styled = Text::from(shown.as_str());
        let styled = if problem {
            styled.error_color_all()
        } else {
            styled.dim_all().italic_all()
        };
        print_text_with_coordinates(styled, x, y, Some(width), None);
        y += 1;
    }
    y
}

fn render_buttons<K: Clone + PartialEq>(
    group: &mut FocusGroup<K>,
    keys: &[K],
    x: usize,
    y: usize,
    width: usize,
) {
    let total: usize = keys
        .iter()
        .filter_map(|key| group.button(key).map(|b| b.natural_width()))
        .sum::<usize>()
        + BUTTON_GAP * keys.len().saturating_sub(1);
    let mut button_x = x + width.saturating_sub(total) / 2;
    for key in keys {
        if let Some(button) = group.button_mut(key) {
            let button_width = button.natural_width();
            button.render(button_x, y);
            button_x += button_width + BUTTON_GAP;
        }
    }
}

fn chunk(text: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(width.max(1))
        .map(|part| part.iter().collect())
        .collect()
}

fn gap() -> &'static str {
    "   "
}

fn pad_to(text: &str, width: usize) -> String {
    let shown = truncate_plain(text, width);
    let len = shown.chars().count();
    format!("{}{}", shown, " ".repeat(width.saturating_sub(len)))
}

fn render_description(text: &str, x: usize, y: usize, width: usize) {
    for (offset, line) in wrap(text, width).into_iter().take(2).enumerate() {
        print_text_with_coordinates(
            Text::from(line.as_str()).color_all(0),
            x,
            y + offset,
            Some(width),
            None,
        );
    }
}

fn render_frame(title: &str, x: usize, y: usize, width: usize, height: usize) {
    let frame = ConfirmDialog::new(title, "")
        .buttons(Vec::<String>::new())
        .width(width);
    let (_, base_height) = frame.size_for(width);
    let mut frame = frame
        .footer_rows(height.saturating_sub(base_height))
        .opened();
    frame.render(x, y, width, height);
}

fn key_hints(hints: &[(&str, &str)], width: usize) -> Text {
    let mut line = "Help: ".to_owned();
    let mut key_ranges = vec![];
    for (index, (key, action)) in hints.iter().enumerate() {
        let separator = if index == 0 { "" } else { ", " };
        let entry = format!("{}{} - {}", separator, key, action);
        if line.chars().count() + entry.chars().count() > width {
            break;
        }
        let start = line.chars().count() + separator.chars().count();
        key_ranges.push(start..start + key.chars().count());
        line.push_str(&entry);
    }
    let mut text = Text::from(line.as_str());
    for range in key_ranges {
        text = text.color_range(3, range);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use zellij_tile::prelude::remote::{PendingTrust, RemoteHost, RemoteOutcome};

    fn server(
        url: &str,
        name: &str,
        status: RemoteServerStatus,
        sessions: &[&str],
    ) -> RemoteServerInfo {
        RemoteServerInfo {
            host: RemoteHost::new(url, name),
            status,
            polling: true,
            sessions: sessions
                .iter()
                .map(|name| RemoteSessionSummary {
                    name: name.to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn online_servers_list_their_sessions_with_keys_no_local_session_can_have() {
        let mut remote = Remote::default();
        remote.update(RemoteConnections {
            servers: vec![
                server("https://a:1", "box", RemoteServerStatus::Online, &["api"]),
                server("https://b:1", "box", RemoteServerStatus::Online, &["api"]),
                server("https://c:1", "off", RemoteServerStatus::Offline, &["web"]),
            ],
            ..Default::default()
        });
        let keys: Vec<String> = remote
            .listed_sessions()
            .into_iter()
            .map(|s| s.key)
            .collect();
        assert_eq!(keys, vec!["box/api".to_owned(), "box-2/api".to_owned()]);
        assert!(keys.iter().all(|key| key.contains('/')));
        assert_eq!(remote.servers_needing_attention(), 1);
    }

    #[test]
    fn adding_waits_for_the_certificate_then_closes_once_logged_in() {
        let mut remote = Remote::default();
        remote.open();
        remote.dialog = Some(Dialog::Form(ServerForm::add()));
        if let Some(Dialog::Form(form)) = remote.dialog.as_mut() {
            form.waiting = true;
        }
        remote.update(RemoteConnections {
            pending_trust: Some(PendingTrust {
                url: "https://a:1".to_owned(),
                fingerprint: "AB:CD".to_owned(),
                changed: false,
                expected: None,
            }),
            ..Default::default()
        });
        assert!(matches!(&remote.dialog, Some(Dialog::Form(form)) if form.trust.is_some()));
        remote.update(RemoteConnections {
            outcome: Some(RemoteOutcome {
                id: 1,
                url: "https://a:1".to_owned(),
                ok: true,
                message: "Logged in".to_owned(),
            }),
            ..Default::default()
        });
        assert!(matches!(remote.dialog, Some(Dialog::List)));
    }

    #[test]
    fn a_failed_login_keeps_the_form_open_with_the_reason() {
        let mut remote = Remote::default();
        remote.dialog = Some(Dialog::Form(ServerForm::add()));
        if let Some(Dialog::Form(form)) = remote.dialog.as_mut() {
            form.waiting = true;
        }
        remote.update(RemoteConnections {
            outcome: Some(RemoteOutcome {
                id: 3,
                url: "https://a:1".to_owned(),
                ok: false,
                message: "The token was not accepted".to_owned(),
            }),
            ..Default::default()
        });
        match &remote.dialog {
            Some(Dialog::Form(form)) => {
                assert!(!form.waiting);
                assert_eq!(form.error.as_deref(), Some("The token was not accepted"));
            },
            _ => panic!("the form closed"),
        }
    }

    #[test]
    fn pasting_fills_the_focused_field_without_line_breaks() {
        let mut remote = Remote::default();
        remote.dialog = Some(Dialog::Form(ServerForm::add()));
        if let Some(Dialog::Form(form)) = remote.dialog.as_mut() {
            form.group.focus(&Field::Token);
        }
        assert!(remote.paste("  abc-123\n"));
        match &remote.dialog {
            Some(Dialog::Form(form)) => {
                assert_eq!(form.text(Field::Token), "abc-123");
                assert_eq!(form.text(Field::Address), "");
            },
            _ => panic!("the form closed"),
        }
        remote.dialog = Some(Dialog::List);
        assert!(!remote.paste("x"));
    }

    #[test]
    fn pasting_a_connection_line_fills_the_whole_form() {
        let mut remote = Remote::default();
        remote.dialog = Some(Dialog::Form(ServerForm::add()));
        let line = ConnectionLine {
            url: "https://box.lan:8082".to_owned(),
            token: "tok-1".to_owned(),
            fingerprint: Some("AB:CD".to_owned()),
        }
        .to_line();
        assert!(remote.paste(&line));
        match &remote.dialog {
            Some(Dialog::Form(form)) => {
                assert_eq!(form.text(Field::Address), "https://box.lan:8082");
                assert_eq!(form.text(Field::Token), "tok-1");
                assert_eq!(form.expected_fingerprint.as_deref(), Some("AB:CD"));
                assert_eq!(form.group.focused_key(), Some(&Field::Name));
            },
            _ => panic!("the form closed"),
        }
    }

    #[test]
    fn the_connection_line_needs_the_running_web_server() {
        let mut remote = Remote::default();
        remote.update(RemoteConnections {
            new_token: Some(zellij_tile::prelude::remote::NewToken {
                name: "token_1".to_owned(),
                token: "tok".to_owned(),
                read_only: false,
            }),
            ..Default::default()
        });
        assert_eq!(remote.connection_line(), None);
        assert_eq!(remote.token_buttons(), vec!["Copy token", "Done"]);
        let mut running = remote.connections.clone().unwrap();
        running.local_server = zellij_tile::prelude::remote::LocalWebServer {
            running: true,
            url: Some("https://box:8082".to_owned()),
            fingerprint: Some("AB".to_owned()),
            ..Default::default()
        };
        remote.update(running);
        assert_eq!(
            remote.connection_line().as_deref(),
            Some("zellij-remote https://box:8082 token=tok fingerprint=AB")
        );
    }

    #[test]
    fn escape_clears_a_filled_field_first_and_cancels_once_it_is_empty() {
        let mut remote = Remote::default();
        remote.open();
        remote.dialog = Some(Dialog::Form(ServerForm::add()));
        let line = ConnectionLine {
            url: "https://box.lan:8082".to_owned(),
            token: "tok-1".to_owned(),
            fingerprint: Some("AB:CD".to_owned()),
        }
        .to_line();
        remote.paste(&line);
        if let Some(Dialog::Form(form)) = remote.dialog.as_mut() {
            form.group.focus(&Field::Address);
        }
        remote.handle_key(&KeyWithModifier::new(BareKey::Esc));
        match &remote.dialog {
            Some(Dialog::Form(form)) => {
                assert_eq!(form.text(Field::Address), "");
                assert_eq!(form.expected_fingerprint, None);
                assert_eq!(form.text(Field::Token), "tok-1");
            },
            _ => panic!("the form closed while its field had text"),
        }
        remote.handle_key(&KeyWithModifier::new(BareKey::Char('c')).with_ctrl_modifier());
        assert!(matches!(remote.dialog, Some(Dialog::List)));
    }

    #[test]
    fn the_tab_line_entry_says_what_it_opens() {
        let mut remote = Remote::default();
        assert_eq!(
            remote.tab_entry().first().map(|(label, _)| label.as_str()),
            Some("+ Connect another machine  Ctrl e")
        );
        remote.update(RemoteConnections {
            servers: vec![server(
                "https://a:1",
                "box",
                RemoteServerStatus::LoginNeeded,
                &[],
            )],
            ..Default::default()
        });
        let entry = remote.tab_entry();
        assert!(entry.iter().all(|(_, warning)| *warning));
        assert_eq!(
            entry.first().map(|(label, _)| label.as_str()),
            Some("⚠ Remote machines: 1 needs attention  Ctrl e")
        );
    }

    #[test]
    fn the_confirmations_say_what_will_happen() {
        let mut remote = Remote::default();
        let message = |remote: &Remote| {
            remote
                .confirm
                .as_ref()
                .map(|(_, dialog)| format!("{:?}", dialog))
                .unwrap_or_default()
        };
        remote.ask(Confirm::Block("laptop".to_owned()));
        let revoke = message(&remote);
        assert!(revoke.contains("Revoke this token?"), "{}", revoke);
        assert!(revoke.contains("will stop working for good"), "{}", revoke);
        assert!(revoke.contains("will be disconnected"), "{}", revoke);
        assert!(!revoke.contains("Block"), "{}", revoke);
        remote.ask(Confirm::Forget("https://box:8082".to_owned()));
        assert!(message(&remote).contains("will be removed"));
        remote.ask(Confirm::Disconnect("1".to_owned()));
        assert!(message(&remote).contains("will be closed"));
        assert!(message(&remote).contains("will keep working"));
    }

    #[test]
    fn reopening_never_shows_a_token_made_earlier() {
        let mut remote = Remote::default();
        remote.update(RemoteConnections {
            new_token: Some(NewToken {
                name: "token_1".to_owned(),
                token: "old".to_owned(),
                read_only: false,
            }),
            ..Default::default()
        });
        assert!(remote.shows_new_token());
        remote.open();
        assert!(!remote.shows_new_token());
        remote.update(RemoteConnections {
            new_token: Some(NewToken {
                name: "token_2".to_owned(),
                token: "new".to_owned(),
                read_only: false,
            }),
            ..Default::default()
        });
        assert!(remote.shows_new_token());
    }

    #[test]
    fn the_list_has_servers_then_machines_connected_here() {
        let mut remote = Remote::default();
        remote.update(RemoteConnections {
            servers: vec![server(
                "https://a:1",
                "box",
                RemoteServerStatus::Online,
                &[],
            )],
            incoming: vec![IncomingToken {
                name: "laptop".to_owned(),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert_eq!(
            remote.rows_of(Page::Here),
            vec![Row::WebServer, Row::NewToken(false), Row::NewToken(true)]
        );
        assert_eq!(
            remote.rows_of(Page::Servers),
            vec![Row::Server("https://a:1".to_owned()), Row::AddServer]
        );
        assert_eq!(
            remote.rows_of(Page::Machines),
            vec![Row::Token("laptop".to_owned())]
        );
        remote.open();
        assert!(remote.menu_focused);
        remote.handle_key(&KeyWithModifier::new(BareKey::Enter));
        assert!(!remote.menu_focused);
        assert!(matches!(remote.dialog, Some(Dialog::List)));
        remote.open_page(Page::Servers);
        remote.handle_key(&KeyWithModifier::new(BareKey::Tab));
        assert_eq!(remote.page, Page::Here);
        remote.handle_key(&KeyWithModifier::new(BareKey::Left));
        assert!(remote.menu_focused);
        remote.handle_key(&KeyWithModifier::new(BareKey::Down));
        assert_eq!(remote.page, Page::Machines);
    }
}
