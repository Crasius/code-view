use std::io;
use std::path::PathBuf;

use review_core::http::image::secure_address;
use review_core::{Connection, ProviderKind};
use serde::{Deserialize, Serialize};

use crate::{AppPaths, TokenVault, atomic_file};

#[derive(Debug, Serialize, Deserialize)]
struct StoredConnection {
    id: String,
    name: String,
    kind: ProviderKind,
    base_url: String,
    #[serde(default)]
    organizations: Vec<String>,
    /// The token as the store's [`TokenVault`] protects it. Absent for anonymous connections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected_token: Option<String>,
    /// The web sign-in password ([`Connection::password`]) as the vault protects it, under its own
    /// vault entry ([`password_account`]). Absent when none is saved, and in files written before
    /// it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected_password: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredConnections {
    connections: Vec<StoredConnection>,
}

/// The list of configured connections, persisted with their tokens in a [`TokenVault`].
pub struct ConnectionStore {
    file: PathBuf,
    vault: TokenVault,
    connections: Vec<Connection>,
    /// Counts the changes saved since the store was made, so a view keyed on it notices an edit
    /// that leaves the number of connections as it was.
    revision: u64,
}

impl ConnectionStore {
    /// The connections file of `paths`, with the vault those paths pick.
    pub fn open(paths: &AppPaths) -> io::Result<Self> {
        Self::load(paths.connections_file(), paths.token_vault())
    }

    pub fn load(file: PathBuf, vault: TokenVault) -> io::Result<Self> {
        let stored: StoredConnections = atomic_file::read_json(&file)?.unwrap_or_default();
        let connections = stored
            .connections
            .into_iter()
            .map(|stored| into_connection(stored, vault))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self { file, vault, connections, revision: 0 })
    }

    /// A store with no connections that saves to `file` once a connection is added. Making it
    /// writes nothing, so a `file` that could not be read stays as it is until the user acts.
    pub fn empty(file: PathBuf, vault: TokenVault) -> Self {
        Self { file, vault, connections: Vec::new(), revision: 0 }
    }

    pub fn all(&self) -> &[Connection] {
        &self.connections
    }

    /// Starts at 0 and grows by one with every upsert or remove the store saves, also a remove of
    /// an id it does not hold.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn find(&self, id: &str) -> Option<&Connection> {
        self.connections.iter().find(|connection| connection.id == id)
    }

    /// Inserts or replaces by id and saves. A save that fails leaves the list as it was, so a retry
    /// (without the token the vault refused) replaces nothing that never reached the file.
    pub fn upsert(&mut self, connection: Connection) -> io::Result<()> {
        let before = self.connections.clone();
        match self.connections.iter_mut().find(|existing| existing.id == connection.id) {
            Some(existing) => *existing = connection,
            None => self.connections.push(connection),
        }
        self.save().inspect_err(|_| self.connections = before)?;
        self.revision += 1;
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> io::Result<()> {
        let before = self.connections.clone();
        self.connections.retain(|connection| connection.id != id);
        self.save().inspect_err(|_| self.connections = before)?;
        self.revision += 1;
        self.vault.forget(id)?;
        self.vault.forget(&password_account(id))
    }

    fn save(&self) -> io::Result<()> {
        let connections = self
            .connections
            .iter()
            .map(|connection| to_stored(connection, self.vault))
            .collect::<io::Result<Vec<_>>>()?;
        atomic_file::write_json(&self.file, &StoredConnections { connections })
    }

    /// A fresh id that is not used yet.
    pub fn next_id(&self, kind: ProviderKind) -> String {
        let prefix = match kind {
            ProviderKind::GitHub => "gh",
            ProviderKind::GitLab => "gl",
            ProviderKind::AzureDevOps => "ado",
            ProviderKind::GitBucket => "gb",
            ProviderKind::Bitbucket => "bb",
        };
        (1..=self.connections.len() + 1)
            .map(|index| format!("{prefix}-{index}"))
            .find(|candidate| self.find(candidate).is_none())
            .expect("one of len + 1 candidates is free")
    }
}

/// The vault entry of the password of the connection `id`: one of its own beside the token's.
fn password_account(id: &str) -> String {
    format!("{id}:password")
}

fn into_connection(stored: StoredConnection, vault: TokenVault) -> io::Result<Connection> {
    let token = stored
        .protected_token
        .as_deref()
        .map(|protected| vault.unprotect(&stored.id, protected))
        .transpose()?;
    let password = stored
        .protected_password
        .as_deref()
        .map(|protected| vault.unprotect(&password_account(&stored.id), protected))
        .transpose()?;
    Ok(Connection {
        id: stored.id,
        name: stored.name,
        kind: stored.kind,
        // Tokens travel over https only (`may_carry_credentials`): a connection saved with plain
        // http to another machine loads as https, its token still under its id; the next save
        // writes the new address.
        base_url: secure_address(&stored.base_url),
        organizations: stored.organizations,
        token,
        password,
    })
}

fn to_stored(connection: &Connection, vault: TokenVault) -> io::Result<StoredConnection> {
    // A connection that lost its token or password leaves nothing behind in the system's store.
    let protect = |account: &str, secret: Option<&str>| match secret {
        Some(secret) => vault.protect(account, secret).map(Some),
        None => vault.forget(account).map(|()| None),
    };
    Ok(StoredConnection {
        id: connection.id.clone(),
        name: connection.name.clone(),
        kind: connection.kind,
        base_url: connection.base_url.clone(),
        organizations: connection.organizations.clone(),
        protected_token: protect(&connection.id, connection.token())?,
        protected_password: protect(&password_account(&connection.id), connection.password())?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VaultProblem;
    use crate::test_support::{TestDir, no_keyring};

    fn work(id: &str) -> Connection {
        Connection {
            id: id.to_owned(),
            name: "Work".into(),
            kind: ProviderKind::GitHub,
            base_url: "https://github.com".into(),
            organizations: vec!["acme".into()],
            token: Some("sample-secret".into()),
            password: None,
        }
    }

    /// DPAPI keeps nothing outside the file; elsewhere the system's store is the user's own (the
    /// login Keychain on macOS), which `cargo test` leaves alone: `-- --ignored` checks it there.
    #[test]
    #[cfg_attr(not(windows), ignore = "writes to the system's token store; run with --ignored")]
    fn persists_connections_without_plain_tokens() {
        let dir = TestDir::new("connections");
        let file = dir.path().join("connections.json");
        let mut store = ConnectionStore::load(file.clone(), TokenVault::System).unwrap();
        let id = store.next_id(ProviderKind::GitHub);
        store.upsert(work(&id)).unwrap();

        let raw = std::fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("sample-secret"));

        let mut reloaded = ConnectionStore::load(file.clone(), TokenVault::System).unwrap();
        assert_eq!(reloaded.find(&id).unwrap().token(), Some("sample-secret"));
        assert_eq!(reloaded.next_id(ProviderKind::GitHub), "gh-2");
        // Removing the connection drops its token wherever the platform keeps it.
        reloaded.remove(&id).unwrap();
        assert_eq!(ConnectionStore::load(file, TokenVault::System).unwrap().all(), []);
    }

    #[test]
    fn folders_a_caller_picked_keep_their_tokens_in_the_file() {
        let root = TestDir::new("file-vault");
        let paths = root.paths();
        assert_eq!(paths.token_vault(), TokenVault::File);
        assert_eq!(
            AppPaths::from_environment().token_vault(),
            TokenVault::System,
            "the user's folders use the system's store"
        );

        let mut store = ConnectionStore::open(&paths).unwrap();
        store.upsert(work("gh-1")).unwrap();
        let mut reloaded = ConnectionStore::open(&paths).unwrap();
        assert_eq!(reloaded.find("gh-1").unwrap().token(), Some("sample-secret"));
        reloaded.remove("gh-1").unwrap();
        assert_eq!(ConnectionStore::open(&paths).unwrap().all(), []);
    }

    #[test]
    fn a_refused_token_saves_nothing_and_the_connection_saves_without_it() {
        let root = TestDir::new("refusing-vault");
        let problem = no_keyring();
        let paths = root.paths().with_token_vault(TokenVault::Refusing(problem));
        let mut store = ConnectionStore::open(&paths).unwrap();

        let error = store.upsert(work("gh-1")).unwrap_err();
        assert_eq!(VaultProblem::of(&error), Some(problem));
        assert!(store.all().is_empty(), "the refused connection is not kept");
        assert_eq!(store.revision(), 0, "a refused save is no change");
        assert_eq!(store.next_id(ProviderKind::GitHub), "gh-1");

        store.upsert(Connection { token: None, ..work("gh-1") }).unwrap();
        let reloaded = ConnectionStore::open(&paths).unwrap();
        assert_eq!(reloaded.all().len(), 1);
        assert_eq!(reloaded.find("gh-1").unwrap().token(), None);
    }

    #[test]
    fn every_saved_change_raises_the_revision_and_a_read_does_not() {
        let root = TestDir::new("revision");
        let paths = root.paths();
        let mut store = ConnectionStore::open(&paths).unwrap();
        assert_eq!(store.revision(), 0);

        store.upsert(work("gh-1")).unwrap();
        assert_eq!(store.revision(), 1, "an added connection");
        store.upsert(Connection { name: "Renamed".into(), ..work("gh-1") }).unwrap();
        assert_eq!(store.all().len(), 1);
        assert_eq!(store.revision(), 2, "an edit that keeps the count");

        assert_eq!(store.find("gh-1").unwrap().name, "Renamed");
        assert_eq!(store.next_id(ProviderKind::GitHub), "gh-2");
        assert_eq!(store.revision(), 2, "reads change nothing");

        store.remove("gh-1").unwrap();
        assert_eq!(store.revision(), 3, "a removed connection");
    }

    /// A file written before passwords existed loads as it was, without one; a saved password
    /// round-trips and never shows in the file of the system's store.
    #[test]
    fn passwords_load_from_old_files_and_round_trip() {
        let root = TestDir::new("passwords");
        let file = root.path().join("connections.json");
        let old = r#"{"connections":[{"id":"gb-1","name":"Team","kind":"GitBucket","base_url":"https://git.example.com","organizations":[],"protected_token":"in-file:sample-secret"}]}"#;
        std::fs::write(&file, old).unwrap();
        let mut store = ConnectionStore::load(file.clone(), TokenVault::File).unwrap();
        let loaded = store.find("gb-1").unwrap().clone();
        assert_eq!((loaded.token(), loaded.password()), (Some("sample-secret"), None));

        store.upsert(Connection { password: Some("hunter2".into()), ..loaded.clone() }).unwrap();
        let reloaded = ConnectionStore::load(file.clone(), TokenVault::File).unwrap();
        assert_eq!(reloaded.find("gb-1").unwrap().password(), Some("hunter2"));

        store.upsert(Connection { password: None, ..loaded }).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("hunter2"), "a cleared password");
        assert_eq!(
            ConnectionStore::load(file, TokenVault::File).unwrap().find("gb-1").unwrap().password(),
            None
        );
    }

    /// A connection saved with plain http to another machine loads with https and keeps its token;
    /// one on this computer keeps its http.
    #[test]
    fn plain_http_to_another_machine_loads_as_https() {
        let root = TestDir::new("plain-http");
        let file = root.path().join("connections.json");
        let saved = r#"{"connections":[
            {"id":"gl-1","name":"Team","kind":"GitLab","base_url":"http://gitlab.example.com:8080/gitlab","organizations":[],"protected_token":"in-file:sample-secret"},
            {"id":"gb-1","name":"Local","kind":"GitBucket","base_url":"http://localhost:8080","organizations":[]}]}"#;
        std::fs::write(&file, saved).unwrap();
        let store = ConnectionStore::load(file, TokenVault::File).unwrap();
        let team = store.find("gl-1").unwrap();
        assert_eq!(
            (team.base_url.as_str(), team.token()),
            ("https://gitlab.example.com:8080/gitlab", Some("sample-secret"))
        );
        assert_eq!(store.find("gb-1").unwrap().base_url, "http://localhost:8080");
    }

    /// On Windows the system's store protects the password in the file, never in plain text.
    #[test]
    #[cfg_attr(not(windows), ignore = "writes to the system's token store; run with --ignored")]
    fn passwords_rest_in_the_system_store() {
        let dir = TestDir::new("password-system");
        let file = dir.path().join("connections.json");
        let mut store = ConnectionStore::load(file.clone(), TokenVault::System).unwrap();
        let connection = Connection { password: Some("sample-password".into()), ..work("gb-9") };
        store.upsert(connection).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("sample-password"));
        let reloaded = ConnectionStore::load(file, TokenVault::System).unwrap();
        assert_eq!(reloaded.find("gb-9").unwrap().password(), Some("sample-password"));
        store.remove("gb-9").unwrap();
    }

    #[test]
    fn an_empty_store_leaves_the_file_until_a_connection_is_saved() {
        let root = TestDir::new("empty-store");
        let file = root.path().join("connections.json");
        std::fs::write(&file, "not json").unwrap();

        let mut store = ConnectionStore::empty(file.clone(), TokenVault::File);
        assert_eq!(store.all(), []);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json", "making it writes nothing");

        store.upsert(work("gh-1")).unwrap();
        let reloaded = ConnectionStore::load(file, TokenVault::File).unwrap();
        assert_eq!(reloaded.find("gh-1").unwrap().token(), Some("sample-secret"));
    }
}
