use crate::remote::RemoteHost;
use crate::remote_session_tokens::{database_exists, open_connection, TokenError};
use rusqlite::OptionalExtension;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, TokenError>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SavedRemoteServer {
    pub url: String,
    pub name: String,
    pub fingerprint: Option<String>,
    pub ca_cert: Option<PathBuf>,
    pub insecure: bool,
    pub polling: bool,
}

impl SavedRemoteServer {
    pub fn host(&self) -> RemoteHost {
        RemoteHost::new(self.url.clone(), self.name.clone())
    }
    pub fn trust(&self) -> crate::remote_http::Trust {
        crate::remote_http::Trust::from_saved(self)
    }
}

fn row_to_server(row: &rusqlite::Row) -> rusqlite::Result<SavedRemoteServer> {
    Ok(SavedRemoteServer {
        url: row.get(0)?,
        name: row.get(1)?,
        fingerprint: row.get(2)?,
        ca_cert: row.get::<_, Option<String>>(3)?.map(PathBuf::from),
        insecure: row.get::<_, i64>(4)? != 0,
        polling: row.get::<_, i64>(5)? != 0,
    })
}

const SELECT_COLUMNS: &str =
    "SELECT server_url, name, fingerprint, ca_cert, insecure, polling FROM remote_servers";

pub fn list_servers() -> Result<Vec<SavedRemoteServer>> {
    if !database_exists() {
        return Ok(vec![]);
    }
    let conn = open_connection()?;
    let mut statement = conn.prepare(&format!("{} ORDER BY name, server_url", SELECT_COLUMNS))?;
    let rows = statement.query_map([], row_to_server)?;
    let mut servers = vec![];
    for row in rows {
        servers.push(row?);
    }
    Ok(servers)
}

pub fn get_server(url: &str) -> Result<Option<SavedRemoteServer>> {
    if !database_exists() {
        return Ok(None);
    }
    let conn = open_connection()?;
    Ok(conn
        .query_row(
            &format!("{} WHERE server_url = ?1", SELECT_COLUMNS),
            [url],
            row_to_server,
        )
        .optional()?)
}

pub fn save_server(server: &SavedRemoteServer) -> Result<()> {
    let conn = open_connection()?;
    conn.execute(
        "INSERT INTO remote_servers (server_url, name, fingerprint, ca_cert, insecure, polling)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(server_url) DO UPDATE SET
            name = excluded.name,
            fingerprint = excluded.fingerprint,
            ca_cert = excluded.ca_cert,
            insecure = excluded.insecure,
            polling = excluded.polling",
        rusqlite::params![
            server.url,
            server.name,
            server.fingerprint,
            server
                .ca_cert
                .as_ref()
                .map(|path| path.to_string_lossy().to_string()),
            server.insecure as i64,
            server.polling as i64,
        ],
    )?;
    Ok(())
}

pub fn rename_server(url: &str, name: &str) -> Result<bool> {
    let conn = open_connection()?;
    Ok(conn.execute(
        "UPDATE remote_servers SET name = ?2 WHERE server_url = ?1",
        [url, name],
    )? > 0)
}

pub fn set_polling(url: &str, polling: bool) -> Result<bool> {
    let conn = open_connection()?;
    Ok(conn.execute(
        "UPDATE remote_servers SET polling = ?2 WHERE server_url = ?1",
        rusqlite::params![url, polling as i64],
    )? > 0)
}

pub fn forget_server(url: &str) -> Result<bool> {
    if !database_exists() {
        return Ok(false);
    }
    let conn = open_connection()?;
    let removed = conn.execute("DELETE FROM remote_servers WHERE server_url = ?1", [url])?;
    conn.execute("DELETE FROM remote_sessions WHERE server_url = ?1", [url])?;
    Ok(removed > 0)
}

pub fn server_for_session_url(session_url: &str) -> Result<Option<SavedRemoteServer>> {
    let base = match crate::remote::normalize_server_url(session_url) {
        Ok(base) => base,
        Err(_) => return Ok(None),
    };
    get_server(&base)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedServer {
    pub url: String,
    pub trust: crate::remote_http::Trust,
    pub fingerprint: Option<String>,
    pub needs_confirmation: bool,
}

pub fn prepare_server(
    url: &str,
    ca_cert: Option<PathBuf>,
    insecure: bool,
) -> std::result::Result<PreparedServer, String> {
    use crate::remote_http::{probe_fingerprint, system_trusts, Trust, DEFAULT_TIMEOUT};
    let url = crate::remote::normalize_server_url(url)?;
    if crate::remote::is_plain_http(&url) {
        if !insecure && !crate::remote::is_loopback_url(&url) {
            return Err(
                "Plain http is only allowed for this machine; use https, or allow it explicitly as insecure"
                    .to_owned(),
            );
        }
        return Ok(PreparedServer {
            url,
            trust: Trust::System,
            fingerprint: None,
            needs_confirmation: false,
        });
    }
    if insecure {
        return Ok(PreparedServer {
            url,
            trust: Trust::Insecure,
            fingerprint: None,
            needs_confirmation: false,
        });
    }
    if let Some(ca_cert) = ca_cert {
        return Ok(PreparedServer {
            url,
            trust: Trust::CaFile(ca_cert),
            fingerprint: None,
            needs_confirmation: false,
        });
    }
    let fingerprint = probe_fingerprint(&url, DEFAULT_TIMEOUT)
        .map_err(|e| e.explain(&url))?
        .ok_or_else(|| "The server sent no certificate".to_owned())?;
    if system_trusts(&url, DEFAULT_TIMEOUT) {
        return Ok(PreparedServer {
            url,
            trust: Trust::System,
            fingerprint: Some(fingerprint),
            needs_confirmation: false,
        });
    }
    Ok(PreparedServer {
        url,
        trust: Trust::Pinned(fingerprint.clone()),
        fingerprint: Some(fingerprint),
        needs_confirmation: true,
    })
}

pub fn finish_server(
    prepared: &PreparedServer,
    name: &str,
    auth_token: &str,
    polling: bool,
) -> std::result::Result<SavedRemoteServer, crate::remote_http::RemoteError> {
    use crate::remote_http::{login, RemoteError, Trust};
    let session_token = login(&prepared.url, &prepared.trust, auth_token)?;
    let name = crate::remote::clean_remote_text(name.trim());
    let server = SavedRemoteServer {
        url: prepared.url.clone(),
        name: if name.is_empty() {
            crate::remote::host_part(&prepared.url)
        } else {
            name
        },
        fingerprint: match &prepared.trust {
            Trust::Pinned(fingerprint) => Some(fingerprint.clone()),
            _ => None,
        },
        ca_cert: match &prepared.trust {
            Trust::CaFile(path) => Some(path.clone()),
            _ => None,
        },
        insecure: prepared.trust == Trust::Insecure,
        polling: get_server(&prepared.url)
            .ok()
            .flatten()
            .map(|existing| existing.polling)
            .unwrap_or(polling),
    };
    save_server(&server).map_err(|e| RemoteError::Protocol(e.to_string()))?;
    crate::remote_session_tokens::save_session_token(&server.url, &session_token)
        .map_err(|e| RemoteError::Protocol(e.to_string()))?;
    Ok(server)
}
