//! Headless export for one vault entry.
//!
//! `credvault export` decrypts the vault in memory and writes exactly one
//! field to stdout. It knows nothing about the consumer: a password manager
//! can pipe the value to any local tool. Secrets are never placed in argv,
//! environment variables, logs, or a temporary file.

use crate::config;
use crate::crypto;
use crate::vault;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

const APP_DIR: &str = "com.credvault.app";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Password,
    Username,
    Title,
    Url,
}

impl Field {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "password" => Some(Self::Password),
            "username" => Some(Self::Username),
            "title" => Some(Self::Title),
            "url" => Some(Self::Url),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Username => "username",
            Self::Title => "title",
            Self::Url => "url",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub entry: Option<String>,
    pub entry_id: Option<String>,
    pub field: Field,
    pub json: bool,
    pub vault: Option<PathBuf>,
    pub yes: bool,
}

#[derive(Error, Debug)]
pub enum BridgeError {
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Vault(String),
    #[error("wrong master password or corrupted vault")]
    Decrypt,
    #[error("no entry titled {0:?}")]
    EntryNotFound(String),
    #[error("no entry with id {0:?}")]
    EntryIdNotFound(String),
    #[error("{count} entries match {selector:?}; use --entry-id")]
    AmbiguousEntry { count: usize, selector: String },
    #[error("entry {0:?} has no {1}")]
    EmptyField(String, String),
    #[error("the selected field contains a newline; use --json")]
    Multiline,
    #[error("refusing to write a secret to the terminal; pipe it or pass --yes")]
    Tty,
    #[error("I/O: {0}")]
    Io(#[from] io::Error),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
}

fn value_for(args: &[String], index: &mut usize, flag: &str) -> Result<String, BridgeError> {
    *index += 1;
    if *index >= args.len() {
        return Err(BridgeError::Usage(format!("{flag} needs a value")));
    }
    let value = args[*index].clone();
    if value.is_empty() {
        return Err(BridgeError::Usage(format!("{flag} needs a value")));
    }
    Ok(value)
}

pub fn parse_args(args: &[String]) -> Result<ExportOptions, BridgeError> {
    let mut entry: Option<String> = None;
    let mut entry_id: Option<String> = None;
    let mut field = Field::Password;
    let mut field_set = false;
    let mut json = false;
    let mut vault: Option<PathBuf> = None;
    let mut yes = false;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--entry" => {
                if entry.is_some() {
                    return Err(BridgeError::Usage("--entry can only be given once".into()));
                }
                entry = Some(value_for(args, &mut index, "--entry")?);
            }
            "--entry-id" => {
                if entry_id.is_some() {
                    return Err(BridgeError::Usage(
                        "--entry-id can only be given once".into(),
                    ));
                }
                entry_id = Some(value_for(args, &mut index, "--entry-id")?);
            }
            "--field" => {
                let value = value_for(args, &mut index, "--field")?;
                field = Field::parse(&value).ok_or_else(|| {
                    BridgeError::Usage("--field must be password, username, title, or url".into())
                })?;
                field_set = true;
            }
            "--vault" => {
                vault = Some(PathBuf::from(value_for(args, &mut index, "--vault")?));
            }
            "--json" => json = true,
            "--yes" => yes = true,
            "--to-keyring" | "--to-loki" => {
                return Err(BridgeError::Usage(
                    "credvault exports to stdout; pipe the command instead of \
                     using a target flag"
                        .into(),
                ));
            }
            _ => {
                return Err(BridgeError::Usage(format!("unknown argument: {arg}")));
            }
        }
        index += 1;
    }
    match (&entry, &entry_id) {
        (Some(_), Some(_)) => {
            return Err(BridgeError::Usage(
                "use --entry or --entry-id, not both".into(),
            ))
        }
        (None, None) => {
            return Err(BridgeError::Usage(
                "--entry or --entry-id is required".into(),
            ))
        }
        _ => {}
    }
    if json && field_set {
        return Err(BridgeError::Usage("use --json or --field, not both".into()));
    }
    Ok(ExportOptions {
        entry,
        entry_id,
        field,
        json,
        vault,
        yes,
    })
}

pub fn resolve_vault_path(explicit: Option<&Path>) -> Result<PathBuf, BridgeError> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    let data_dir = dirs::data_dir()
        .ok_or_else(|| BridgeError::Vault("cannot locate the application data directory".into()))?
        .join(APP_DIR);
    let config_path = data_dir.join("config.json");
    let cfg = config::read_config(&config_path)
        .map_err(|error| BridgeError::Vault(format!("{}: {error}", config_path.display())))?;
    if cfg.vault_path.trim().is_empty() {
        Ok(data_dir.join("vault.cvault"))
    } else {
        Ok(PathBuf::from(cfg.vault_path))
    }
}

fn find_entry_index(body: &vault::VaultBody, opts: &ExportOptions) -> Result<usize, BridgeError> {
    if let Some(id) = &opts.entry_id {
        return body
            .entries
            .iter()
            .position(|entry| &entry.id == id)
            .ok_or_else(|| BridgeError::EntryIdNotFound(id.clone()));
    }
    let query = opts
        .entry
        .as_deref()
        .ok_or_else(|| BridgeError::Usage("an entry is required".into()))?
        .trim();
    let matches: Vec<usize> = body
        .entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.title.trim().eq_ignore_ascii_case(query))
        .map(|(index, _)| index)
        .collect();
    match matches.as_slice() {
        [] => Err(BridgeError::EntryNotFound(query.to_string())),
        [index] => Ok(*index),
        _ => Err(BridgeError::AmbiguousEntry {
            count: matches.len(),
            selector: query.to_string(),
        }),
    }
}

fn field_value(entry: &vault::Entry, field: Field) -> Result<String, BridgeError> {
    let value = match field {
        Field::Password => entry.password.clone(),
        Field::Username => entry.username.clone(),
        Field::Title => entry.title.clone(),
        Field::Url => entry.url.clone().unwrap_or_default(),
    };
    if value.is_empty() && matches!(field, Field::Password | Field::Url) {
        return Err(BridgeError::EmptyField(
            entry.title.clone(),
            field.label().to_string(),
        ));
    }
    if value.contains('\n') || value.contains('\r') {
        return Err(BridgeError::Multiline);
    }
    Ok(value)
}

pub fn export_entry(
    opts: &ExportOptions,
    vault_path: &Path,
    master_password: &str,
    out: &mut dyn Write,
) -> Result<(), BridgeError> {
    let (header, payload) = vault::read_vault(vault_path)
        .map_err(|error| BridgeError::Vault(format!("{}: {error}", vault_path.display())))?;
    let (nonce, ciphertext, tag) = vault::split_payload(&payload)
        .map_err(|error| BridgeError::Vault(format!("{}: {error}", vault_path.display())))?;
    let key = crypto::derive_key(master_password, &header.argon2_salt, &header.argon2_params)
        .map_err(|_| BridgeError::Vault("key derivation failed".into()))?;
    let plaintext = Zeroizing::new(crypto::decrypt(&key, nonce, ciphertext, tag).map_err(
        |error| match error {
            crypto::CryptoError::Decryption => BridgeError::Decrypt,
            _ => BridgeError::Vault("vault decryption failed".into()),
        },
    )?);
    let mut body: vault::VaultBody = serde_json::from_slice(plaintext.as_slice())
        .map_err(|_| BridgeError::Vault("invalid vault body".into()))?;
    let index = find_entry_index(&body, opts)?;
    let text: Zeroizing<String> = if opts.json {
        Zeroizing::new(serde_json::to_string(&body.entries[index])?)
    } else {
        Zeroizing::new(field_value(&body.entries[index], opts.field)?)
    };
    let write_result = writeln!(out, "{}", text.as_str());
    for entry in &mut body.entries {
        entry.password.zeroize();
    }
    write_result?;
    Ok(())
}

fn check_terminal(is_terminal: bool, yes: bool) -> Result<(), BridgeError> {
    if is_terminal && !yes {
        Err(BridgeError::Tty)
    } else {
        Ok(())
    }
}

pub fn print_help() {
    println!(
        "usage: credvault export --entry TITLE \
         [--field password|username|title|url] [--vault PATH] [--yes]"
    );
    println!("       credvault export --entry-id UUID ...");
    println!("       credvault export --entry TITLE --json ...");
    println!();
    println!("Prints one field of one vault entry to stdout.");
    println!("Refuses to write a secret to a terminal unless --yes is given.");
}

pub fn run_cli_export(args: &[String]) -> Result<(), BridgeError> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return Ok(());
    }
    let opts = parse_args(args)?;
    check_terminal(io::stdout().is_terminal(), opts.yes)?;
    let vault_path = resolve_vault_path(opts.vault.as_deref())?;
    let master = Zeroizing::new(rpassword::prompt_password("CredVault master password: ")?);
    let mut out = io::stdout().lock();
    export_entry(&opts, &vault_path, master.as_str(), &mut out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_path(tag: &str) -> PathBuf {
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "credvault_bridge_{}_{}_{}.cvault",
            std::process::id(),
            count,
            tag
        ))
    }

    fn entry(title: &str, password: &str) -> vault::Entry {
        vault::Entry {
            id: format!("id-{title}"),
            created_at: 1_700_000_000,
            modified_at: 1_700_000_000,
            title: title.to_string(),
            username: format!("user-{title}"),
            password: password.to_string(),
            url: Some(format!("https://example.com/{title}")),
        }
    }

    fn write_vault(path: &Path, password: &str, entries: Vec<vault::Entry>) {
        let now = 1_700_000_000;
        let body = vault::VaultBody {
            schema_version: 1,
            vault_id: "test-vault".to_string(),
            created_at: now,
            modified_at: now,
            entries,
            deleted_entry_ids: vec![],
        };
        let json = serde_json::to_vec(&body).unwrap();
        let salt = [0x42u8; 16];
        let params = crypto::Argon2Params {
            memory: 8_192,
            iterations: 1,
            parallelism: 1,
        };
        let key = crypto::derive_key(password, &salt, &params).unwrap();
        let (nonce, ciphertext, tag) = crypto::encrypt(&key, &json).unwrap();
        let header = vault::VaultHeader {
            version: vault::CURRENT_VERSION,
            argon2_salt: salt,
            argon2_params: params,
            created_at: now,
            modified_at: now,
            vault_id: [0u8; 16],
        };
        let mut bytes = vault::write_vault_header(&header);
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(&ciphertext);
        bytes.extend_from_slice(&tag);
        std::fs::write(path, bytes).unwrap();
    }

    fn options(entry: &str) -> ExportOptions {
        ExportOptions {
            entry: Some(entry.to_string()),
            entry_id: None,
            field: Field::Password,
            json: false,
            vault: None,
            yes: false,
        }
    }

    fn export_to_string(
        opts: &ExportOptions,
        path: &Path,
        password: &str,
    ) -> Result<String, BridgeError> {
        let mut out = Vec::new();
        export_entry(opts, path, password, &mut out)?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn exports_only_the_selected_password() {
        let path = temp_path("password");
        write_vault(
            &path,
            "master",
            vec![
                entry("gmail personal", "app-secret"),
                entry("other", "other-secret"),
            ],
        );
        let before = std::fs::read(&path).unwrap();
        let output = export_to_string(&options("gmail personal"), &path, "master").unwrap();
        assert_eq!(output, "app-secret\n");
        assert!(!output.contains("other-secret"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn exports_a_named_field() {
        let path = temp_path("field");
        write_vault(&path, "master", vec![entry("gmail personal", "app-secret")]);
        let mut opts = options("gmail personal");
        opts.field = Field::Username;
        let output = export_to_string(&opts, &path, "master").unwrap();
        assert_eq!(output, "user-gmail personal\n");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn exports_json_for_one_entry() {
        let path = temp_path("json");
        write_vault(&path, "master", vec![entry("gmail personal", "app-secret")]);
        let mut opts = options("gmail personal");
        opts.json = true;
        let output = export_to_string(&opts, &path, "master").unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["title"], "gmail personal");
        assert_eq!(value["password"], "app-secret");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn entry_id_selects_exactly_one_entry() {
        let path = temp_path("id");
        write_vault(
            &path,
            "master",
            vec![
                entry("gmail personal", "app-secret"),
                entry("other", "other-secret"),
            ],
        );
        let mut opts = options("unused");
        opts.entry = None;
        opts.entry_id = Some("id-other".to_string());
        let output = export_to_string(&opts, &path, "master").unwrap();
        assert_eq!(output, "other-secret\n");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn missing_entry_is_an_error() {
        let path = temp_path("missing");
        write_vault(&path, "master", vec![entry("gmail personal", "app-secret")]);
        let error = export_to_string(&options("nope"), &path, "master").unwrap_err();
        assert!(matches!(error, BridgeError::EntryNotFound(_)));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn ambiguous_title_is_an_error() {
        let path = temp_path("ambiguous");
        write_vault(
            &path,
            "master",
            vec![entry("same", "one"), entry("same", "two")],
        );
        let error = export_to_string(&options("same"), &path, "master").unwrap_err();
        assert!(matches!(
            error,
            BridgeError::AmbiguousEntry { count: 2, .. }
        ));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn wrong_master_password_is_an_error() {
        let path = temp_path("wrong");
        write_vault(&path, "master", vec![entry("gmail personal", "app-secret")]);
        let error = export_to_string(&options("gmail personal"), &path, "wrong").unwrap_err();
        assert!(matches!(error, BridgeError::Decrypt));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn multiline_password_requires_json() {
        let path = temp_path("multiline");
        write_vault(
            &path,
            "master",
            vec![entry("gmail personal", "line1\nline2")],
        );
        let error = export_to_string(&options("gmail personal"), &path, "master").unwrap_err();
        assert!(matches!(error, BridgeError::Multiline));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn missing_url_is_an_error() {
        let path = temp_path("url");
        let mut item = entry("gmail personal", "app-secret");
        item.url = None;
        write_vault(&path, "master", vec![item]);
        let mut opts = options("gmail personal");
        opts.field = Field::Url;
        let error = export_to_string(&opts, &path, "master").unwrap_err();
        assert!(matches!(error, BridgeError::EmptyField(_, _)));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn parses_export_options() {
        let opts = parse_args(&[
            "--entry".into(),
            "gmail personal".into(),
            "--field".into(),
            "password".into(),
            "--yes".into(),
        ])
        .unwrap();
        assert_eq!(opts.entry.as_deref(), Some("gmail personal"));
        assert_eq!(opts.field, Field::Password);
        assert!(opts.yes);
    }

    #[test]
    fn rejects_json_and_field_together() {
        let error = parse_args(&[
            "--entry".into(),
            "x".into(),
            "--json".into(),
            "--field".into(),
            "password".into(),
        ])
        .unwrap_err();
        assert!(matches!(error, BridgeError::Usage(_)));
    }

    #[test]
    fn requires_exactly_one_selector() {
        assert!(matches!(
            parse_args(&[]).unwrap_err(),
            BridgeError::Usage(_)
        ));
        assert!(matches!(
            parse_args(&[
                "--entry".into(),
                "x".into(),
                "--entry-id".into(),
                "y".into(),
            ])
            .unwrap_err(),
            BridgeError::Usage(_)
        ));
    }

    #[test]
    fn rejects_old_target_flags() {
        let error = parse_args(&[
            "--entry".into(),
            "x".into(),
            "--to-loki".into(),
            "mail".into(),
        ])
        .unwrap_err();
        assert!(matches!(error, BridgeError::Usage(_)));
    }

    #[test]
    fn terminal_guard_requires_yes() {
        assert!(check_terminal(true, false).is_err());
        assert!(check_terminal(true, true).is_ok());
        assert!(check_terminal(false, false).is_ok());
    }

    #[test]
    fn explicit_vault_path_wins() {
        let path = PathBuf::from("/tmp/example.cvault");
        assert_eq!(resolve_vault_path(Some(&path)).unwrap(), path);
    }
}
