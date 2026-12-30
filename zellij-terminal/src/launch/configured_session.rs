use crate::launch::Refusal;
use std::path::PathBuf;
use zellij_client::session_resolution::{self, AttachTarget};
use zellij_client::ClientInfo;
use zellij_utils::app_control::OpenWindowRequest;
use zellij_utils::cli::TerminalArgs;
use zellij_utils::input::options::Options as SessionOptions;
use zellij_utils::sessions::{
    resurrection_layout, session_exists, session_listing_error_message, validate_session_name,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfiguredSession {
    pub(crate) name: String,
    pub(crate) attach: bool,
}

impl ConfiguredSession {
    pub(crate) fn from_options(options: &SessionOptions) -> Option<ConfiguredSession> {
        options.session_name.clone().map(|name| ConfiguredSession {
            name,
            attach: options.attach_to_session.unwrap_or(false),
        })
    }

    pub(crate) fn apply(&self, request: &mut OpenWindowRequest) {
        request.session = Some(self.name.clone());
        request.create = true;
        request.configured_attach = Some(self.attach);
    }

    pub(crate) fn conflict(&self) -> Option<String> {
        if self.attach {
            return None;
        }
        match find(&self.name) {
            Ok(Found::Running) => Some(running(&self.name)),
            Ok(Found::Restorable) => Some(stopped(&self.name)),
            Ok(Found::Missing) | Err(_) => None,
        }
    }
}

pub(crate) fn plain_launch(args: &TerminalArgs) -> bool {
    let attach = &args.attach;
    attach.session_name.is_none()
        && attach.index.is_none()
        && args.command().is_empty()
        && !args.new_session
        && !args.watch
        && !args.headless
        && args.record.is_none()
        && args.duration_secs.is_none()
        && !args.background
        && !args.inbox
        && !args.sessions
        && (args.working_directory.is_none() || args.from_double_click)
}

pub(crate) fn configured_target(
    args: &TerminalArgs,
    options: &SessionOptions,
) -> Result<Option<ConfiguredSession>, Refusal> {
    if !plain_launch(args) {
        return Ok(None);
    }
    let Some(configured) = ConfiguredSession::from_options(options) else {
        return Ok(None);
    };
    validate_session_name(&configured.name).map_err(Refusal::new)?;
    Ok(Some(configured))
}

enum Found {
    Running,
    Restorable,
    Missing,
}

fn find(name: &str) -> Result<Found, String> {
    if session_exists(name).map_err(session_listing_error_message)? {
        return Ok(Found::Running);
    }
    match resurrection_layout(name)? {
        Some(_) => Ok(Found::Restorable),
        None => Ok(Found::Missing),
    }
}

fn running(name: &str) -> String {
    refusal(
        name,
        "is already running, in another window or terminal or in the background",
        "joins it",
    )
}

fn stopped(name: &str) -> String {
    refusal(
        name,
        "exists but is not running (it was saved when it ended and can be restored)",
        "restores it with its tabs and panes",
    )
}

fn refusal(name: &str, state: &str, attach_does: &str) -> String {
    format!(
        "The session \"{name}\" {state}.\n\n\
         Your configuration sets session_name \"{name}\", so Zellij opens that session when it \
         starts. attach_to_session is not turned on, so Zellij only creates \"{name}\" when no \
         session by that name exists, and never joins one that already does.\n\n\
         To always open \"{name}\" when Zellij starts, add attach_to_session true to your \
         configuration: Zellij then {attach_does}, or creates it if it does not exist.\n\n\
         To open a new session instead, use New Window, or run: zellij terminal --new-session"
    )
}

pub(crate) fn configured_client(
    name: &str,
    attach: bool,
    options: &SessionOptions,
    cwd: Option<PathBuf>,
) -> Result<ClientInfo, String> {
    validate_session_name(name)?;
    match find(name)? {
        Found::Running if attach => Ok(ClientInfo::Attach(name.to_owned(), options.clone())),
        Found::Running => Err(running(name)),
        Found::Restorable if attach => {
            let target = AttachTarget {
                session_name: Some(name.to_owned()),
                ..AttachTarget::default()
            };
            session_resolution::resolve_attach(target, options.clone(), cwd)
                .map(|resolved| resolved.client)
                .map_err(|failure| failure.text())
        },
        Found::Restorable => Err(stopped(name)),
        Found::Missing => Ok(ClientInfo::New(name.to_owned(), None, cwd, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zellij_utils::cli::AttachArgs;

    fn configured(name: &str, attach: Option<bool>) -> SessionOptions {
        SessionOptions {
            session_name: Some(name.to_owned()),
            attach_to_session: attach,
            ..SessionOptions::default()
        }
    }

    #[test]
    fn a_bare_launch_and_a_double_click_are_plain_launches() {
        assert!(plain_launch(&TerminalArgs::default()));
        assert!(plain_launch(&TerminalArgs {
            working_directory: Some(PathBuf::from("/home/me")),
            from_double_click: true,
            ..TerminalArgs::default()
        }));
    }

    #[test]
    fn any_named_session_command_folder_or_special_run_is_not_a_plain_launch() {
        let named = |attach: AttachArgs| TerminalArgs {
            attach,
            ..TerminalArgs::default()
        };
        let cases = [
            named(AttachArgs {
                session_name: Some("api".to_owned()),
                ..AttachArgs::default()
            }),
            named(AttachArgs {
                index: Some(0),
                ..AttachArgs::default()
            }),
            named(AttachArgs {
                initial_command: vec!["htop".to_owned()],
                ..AttachArgs::default()
            }),
            TerminalArgs {
                execute: vec!["htop".to_owned()],
                ..TerminalArgs::default()
            },
            TerminalArgs {
                working_directory: Some(PathBuf::from("/srv/api")),
                ..TerminalArgs::default()
            },
            TerminalArgs {
                new_session: true,
                ..TerminalArgs::default()
            },
            TerminalArgs {
                watch: true,
                ..TerminalArgs::default()
            },
            TerminalArgs {
                headless: true,
                ..TerminalArgs::default()
            },
            TerminalArgs {
                record: Some(PathBuf::from("/tmp/recording")),
                ..TerminalArgs::default()
            },
            TerminalArgs {
                duration_secs: Some(1),
                ..TerminalArgs::default()
            },
            TerminalArgs {
                background: true,
                ..TerminalArgs::default()
            },
            TerminalArgs {
                inbox: true,
                ..TerminalArgs::default()
            },
            TerminalArgs {
                sessions: true,
                ..TerminalArgs::default()
            },
        ];
        for args in cases {
            assert!(!plain_launch(&args), "{:?}", args);
        }
    }

    #[test]
    fn the_configured_session_is_taken_for_plain_launches_only() {
        let options = configured("main", Some(true));
        assert_eq!(
            configured_target(&TerminalArgs::default(), &options)
                .ok()
                .flatten(),
            Some(ConfiguredSession {
                name: "main".to_owned(),
                attach: true
            })
        );
        let fresh = TerminalArgs {
            new_session: true,
            ..TerminalArgs::default()
        };
        assert_eq!(configured_target(&fresh, &options).ok().flatten(), None);
        assert_eq!(
            configured_target(&TerminalArgs::default(), &SessionOptions::default())
                .ok()
                .flatten(),
            None
        );
    }

    #[test]
    fn attaching_is_off_unless_the_configuration_turns_it_on() {
        assert_eq!(
            ConfiguredSession::from_options(&configured("main", None)),
            Some(ConfiguredSession {
                name: "main".to_owned(),
                attach: false
            })
        );
    }

    #[test]
    fn an_invalid_configured_session_name_is_refused_rather_than_ending_the_app() {
        let refusal = configured_target(&TerminalArgs::default(), &configured("a/b", Some(true)))
            .err()
            .expect("a name with a slash to be refused");
        assert_eq!(refusal.text, "Session name cannot contain '/'.");
        assert_eq!(
            configured_client("a/b", true, &SessionOptions::default(), None).err(),
            Some("Session name cannot contain '/'.".to_owned())
        );
    }

    #[test]
    fn a_configured_session_that_does_not_exist_is_created_in_the_chosen_folder() {
        let name = format!("zellij-terminal-configured-missing-{}", std::process::id());
        let folder = PathBuf::from("/tmp/zellij-terminal-configured-folder");
        for attach in [true, false] {
            match configured_client(
                &name,
                attach,
                &SessionOptions::default(),
                Some(folder.clone()),
            ) {
                Ok(ClientInfo::New(found, layout, cwd, initial_panes)) => {
                    assert_eq!(found, name);
                    assert_eq!(layout, None);
                    assert_eq!(cwd, Some(folder.clone()));
                    assert!(initial_panes.is_none());
                },
                other => panic!("a missing configured session resolved to {:?}", other),
            }
            let session = ConfiguredSession {
                name: name.clone(),
                attach,
            };
            assert_eq!(session.conflict(), None);
        }
    }

    #[test]
    fn a_refusal_says_why_and_what_turning_attach_on_or_a_new_session_would_do() {
        for text in [running("main"), stopped("main")] {
            assert!(text.starts_with("The session \"main\" "), "{}", text);
            assert!(text.contains("session_name \"main\""), "{}", text);
            assert!(text.contains("attach_to_session true"), "{}", text);
            assert!(text.contains("zellij terminal --new-session"), "{}", text);
        }
        assert!(running("main").contains("is already running"));
        assert!(running("main").contains("joins it"));
        assert!(stopped("main").contains("restores it"));
    }

    #[test]
    fn a_configured_session_marks_the_window_request() {
        let mut request = OpenWindowRequest {
            cwd: Some(PathBuf::from("/srv")),
            ..Default::default()
        };
        ConfiguredSession {
            name: "main".to_owned(),
            attach: false,
        }
        .apply(&mut request);
        assert_eq!(
            request,
            OpenWindowRequest {
                session: Some("main".to_owned()),
                create: true,
                configured_attach: Some(false),
                cwd: Some(PathBuf::from("/srv")),
                ..Default::default()
            }
        );
    }
}
