use std::{
    env::{consts::OS, temp_dir},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use reqwest_dav::{
    Depth,
    list_cmd::{ListEntity, ListFile},
};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;

use crate::{config::Config, utils::dirs};

// new backup dir
#[cfg(not(feature = "verge-dev"))]
const BACKUP_DIR: &str = "clash-verge-self";
#[cfg(feature = "verge-dev")]
const BACKUP_DIR: &str = "clash-verge-self-dev-test";

const TIME_FORMAT_PATTERN: &str = "%Y-%m-%d_%H-%M-%S";

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupType {
    Local,
    Webdav,
}

#[derive(Debug, Serialize)]
pub struct BackupFile {
    pub filename: String,
    pub href: String,
    pub last_modified: String,
    pub content_length: u64,
    pub content_type: String,
    pub tag: String,
}

pub fn local_backup_dir() -> Result<PathBuf> {
    if let Some(custom_dir) = Config::verge()
        .latest()
        .local_backup_dir
        .as_ref()
        .map(|dir| dir.trim())
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
    {
        return Ok(custom_dir);
    }

    let backup_dir = dirs::backup_dir()?;
    // make sure the backup dir exists
    if !backup_dir.exists() {
        fs::create_dir_all(&backup_dir)?;
    }

    Ok(backup_dir)
}

fn create_backup(local_save: bool, only_backup_profiles: bool) -> Result<(String, PathBuf)> {
    let now = chrono::Local::now().format(TIME_FORMAT_PATTERN).to_string();

    let zip_file_name = format!(
        "{}-{}backup-{}.zip",
        OS,
        if only_backup_profiles { "profiles-" } else { "" },
        now
    );

    let zip_path = if local_save {
        local_backup_dir()?.join(&zip_file_name)
    } else {
        temp_dir().join(&zip_file_name)
    };

    let file = fs::File::create(&zip_path)?;
    let mut zip = zip::ZipWriter::new(file);

    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    fn add_file_to_zip(
        zip: &mut zip::ZipWriter<fs::File>,
        path: &Path,
        zip_path: &str,
        options: SimpleFileOptions,
    ) -> Result<()> {
        zip.start_file(zip_path, options)?;
        zip.write_all(&fs::read(path)?)?;
        Ok(())
    }

    // Add profile files
    zip.add_directory("profiles/", SimpleFileOptions::default())?;
    let profile_dir = dirs::app_profiles_dir()?;
    for entry in fs::read_dir(&profile_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            let backup_path = format!("profiles/{}", entry.file_name().to_string_lossy());
            add_file_to_zip(&mut zip, &path, &backup_path, options)?;
        }
    }

    // Add additional files if not only backing up profiles
    if !only_backup_profiles {
        add_file_to_zip(&mut zip, &dirs::clash_path()?, dirs::CLASH_CONFIG, options)?;
        add_file_to_zip(&mut zip, &dirs::verge_path()?, dirs::VERGE_CONFIG, options)?;
    }

    add_file_to_zip(&mut zip, &dirs::profiles_path()?, dirs::PROFILE_YAML, options)?;
    zip.finish()?;

    Ok((zip_file_name, zip_path))
}

pub async fn create_backup_by_type(backup_type: BackupType, only_backup_profiles: bool) -> Result<(String, PathBuf)> {
    let local_save = matches!(backup_type, BackupType::Local);
    let (file_name, file_path) = create_backup(local_save, only_backup_profiles)?;

    if matches!(backup_type, BackupType::Webdav) {
        WebDav::upload_file(&file_path, &file_name).await?;
        let _ = fs::remove_file(&file_path);
    }

    Ok((file_name, file_path))
}

pub fn apply_backup_file(file_path: PathBuf) -> Result<()> {
    let file = fs::File::open(file_path)?;
    let mut zip: zip::ZipArchive<fs::File> = zip::ZipArchive::new(file)?;
    zip.extract(dirs::app_home_dir()?)?;
    Ok(())
}

fn local_backup_file_path(file_name: String) -> Result<PathBuf> {
    if file_name.is_empty() || file_name.contains(['/', '\\', '\0']) {
        anyhow::bail!("invalid backup file name");
    }
    let file_name = Path::new(&file_name).file_name().context("invalid backup file name")?;
    Ok(local_backup_dir()?.join(file_name))
}

fn local_backup_file(entry: fs::DirEntry) -> Option<BackupFile> {
    let path = entry.path();
    if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("zip") {
        return None;
    }

    let Ok(metadata) = entry.metadata() else {
        return None;
    };
    let last_modified = metadata
        .modified()
        .ok()
        .map(|time| chrono::DateTime::<chrono::Local>::from(time).to_rfc3339())
        .unwrap_or_default();
    let filename = entry.file_name().to_string_lossy().to_string();

    Some(BackupFile {
        filename,
        href: path.to_string_lossy().to_string(),
        last_modified,
        content_length: metadata.len(),
        content_type: "application/zip".into(),
        tag: String::new(),
    })
}

fn webdav_backup_file(file: ListFile) -> BackupFile {
    let filename = file.href.split('/').next_back().unwrap_or_default().to_string();

    BackupFile {
        filename,
        href: file.href,
        last_modified: file.last_modified.to_rfc3339(),
        content_length: file.content_length.max(0) as u64,
        content_type: file.content_type,
        tag: file.tag.unwrap_or_default(),
    }
}

pub async fn apply_backup_file_by_type(backup_type: BackupType, file_name: String) -> Result<()> {
    match backup_type {
        BackupType::Local => {
            let file_path = local_backup_file_path(file_name)?;
            apply_backup_file(file_path)?;
        }
        BackupType::Webdav => {
            let backup_archive = dirs::backup_archive_file()?;
            WebDav::download_file(&file_name, &backup_archive).await?;
            apply_backup_file(backup_archive)?;
        }
    }

    Ok(())
}

pub async fn list_backup_files(backup_type: BackupType) -> Result<Vec<BackupFile>> {
    let files = match backup_type {
        BackupType::Local => {
            let backup_dir = local_backup_dir()?;
            let mut files = Vec::new();

            for entry in fs::read_dir(backup_dir)? {
                if let Some(file) = local_backup_file(entry?) {
                    files.push(file);
                }
            }

            files
        }
        BackupType::Webdav => WebDav::list_file().await?.into_iter().map(webdav_backup_file).collect(),
    };

    Ok(files)
}

pub async fn delete_backup_file(backup_type: BackupType, file_name: String) -> Result<()> {
    match backup_type {
        BackupType::Local => {
            let file_path = local_backup_file_path(file_name)?;
            if file_path.is_file() {
                fs::remove_file(file_path)?;
            }
        }
        BackupType::Webdav => {
            WebDav::delete_file(file_name).await?;
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WebDavErrorKind {
    Config,
    Auth,
    Forbidden,
    NotFound,
    Conflict,
    Network,
    Server,
    Unknown,
}

impl WebDavErrorKind {
    fn code(self) -> &'static str {
        match self {
            Self::Config => "webdav_config_missing",
            Self::Auth => "webdav_auth_failed",
            Self::Forbidden => "webdav_forbidden",
            Self::NotFound => "webdav_not_found",
            Self::Conflict => "webdav_conflict",
            Self::Network => "webdav_network",
            Self::Server => "webdav_server",
            Self::Unknown => "webdav_unknown",
        }
    }

    fn from_status(response_code: u16) -> Self {
        match response_code {
            401 => Self::Auth,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            409 => Self::Conflict,
            500..=599 => Self::Server,
            _ => Self::Unknown,
        }
    }

    fn into_anyhow(self) -> anyhow::Error {
        anyhow::Error::new(WebDavError { kind: self })
    }
}

/// User-facing WebDAV error. The command layer only forwards the stable code;
/// the detailed server error is written to the log by [`WebDav::webdav_error`].
#[derive(Debug)]
struct WebDavError {
    kind: WebDavErrorKind,
}

impl std::fmt::Display for WebDavError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind.code())
    }
}

impl std::error::Error for WebDavError {}

pub struct WebDav;

impl WebDav {
    fn classify_error(err: &reqwest_dav::Error) -> WebDavErrorKind {
        use reqwest_dav::{DecodeError, Error, ReqwestDecodeError, ServerError, StatusMismatchedError};

        match err {
            Error::Decode(DecodeError::StatusMismatched(StatusMismatchedError { response_code, .. }))
            | Error::Decode(DecodeError::Server(ServerError { response_code, .. })) => {
                WebDavErrorKind::from_status(*response_code)
            }
            // A 207 body with failed members; use the first failure to pick the reason.
            Error::Partial(multi) => multi
                .responses
                .iter()
                .find(|response| !(200..300).contains(&response.status))
                .map_or(WebDavErrorKind::Unknown, |response| {
                    WebDavErrorKind::from_status(response.status)
                }),
            Error::MissingAuthContext => WebDavErrorKind::Auth,
            Error::ReqwestDecode(ReqwestDecodeError::Url(_)) => WebDavErrorKind::Config,
            Error::Reqwest(_) | Error::ReqwestDecode(_) => WebDavErrorKind::Network,
            _ => WebDavErrorKind::Unknown,
        }
    }

    fn webdav_error(err: reqwest_dav::Error) -> anyhow::Error {
        tracing::error!("webdav request failed: {err:?}");
        Self::classify_error(&err).into_anyhow()
    }

    fn network_error(context: &str, err: impl std::fmt::Debug) -> anyhow::Error {
        tracing::error!("webdav {context} failed: {err:?}");
        WebDavErrorKind::Network.into_anyhow()
    }

    fn config_error() -> anyhow::Error {
        WebDavErrorKind::Config.into_anyhow()
    }

    fn build_client(url: String, username: String, password: String) -> Result<reqwest_dav::Client> {
        // reqwest_dav 0.4 appends path segments verbatim, so a trailing slash in the
        // configured host would yield a double slash (e.g. /dav//clash-verge-self);
        // some servers reject those paths with 409 AncestorsNotFound.
        let host = url.trim().trim_end_matches('/').to_string();
        reqwest_dav::ClientBuilder::new()
            .set_host(host)
            .set_auth(reqwest_dav::Auth::Basic(username, password))
            .build()
            .map_err(Self::webdav_error)
    }

    fn connect() -> Result<reqwest_dav::Client> {
        let (url, username, password) = {
            let verge = Config::verge();
            let verge = verge.latest();
            (
                verge.webdav_url.clone(),
                verge.webdav_username.clone(),
                verge.webdav_password.clone(),
            )
        };

        Self::client_from_options(url, username, password)
    }

    fn client_from_options(
        url: Option<String>,
        username: Option<String>,
        password: Option<String>,
    ) -> Result<reqwest_dav::Client> {
        let (Some(url), Some(username), Some(password)) = (url, username, password) else {
            let msg = "webdav config is not set";
            tracing::error!("{msg}");
            return Err(Self::config_error());
        };
        if url.trim().is_empty() {
            let msg = "webdav url config is empty";
            tracing::error!("{msg}");
            return Err(Self::config_error());
        }

        Self::build_client(url, username, password)
    }

    fn is_method_not_allowed(err: &reqwest_dav::Error) -> bool {
        matches!(
            err,
            reqwest_dav::Error::Decode(reqwest_dav::DecodeError::Server(reqwest_dav::ServerError {
                response_code: 405,
                ..
            }))
        )
    }

    fn is_missing_collection(err: &reqwest_dav::Error) -> bool {
        matches!(
            err,
            reqwest_dav::Error::Decode(reqwest_dav::DecodeError::StatusMismatched(
                reqwest_dav::StatusMismatchedError {
                    response_code: 404 | 409,
                    ..
                }
            ))
        )
    }

    async fn ensure_backup_dir(client: &reqwest_dav::Client) -> Result<()> {
        match client.list(BACKUP_DIR, Depth::Number(0)).await {
            Ok(_) => return Ok(()),
            Err(err) if Self::is_missing_collection(&err) => {}
            // Auth, network, and other failures are not "directory missing"; surface them
            // instead of masking them with a MKCOL error.
            Err(err) => return Err(Self::webdav_error(err)),
        }

        match client.mkcol(BACKUP_DIR).await {
            Ok(()) => Ok(()),
            // MKCOL answers 405 when the collection already exists, e.g. created concurrently.
            Err(err) if Self::is_method_not_allowed(&err) => Ok(()),
            Err(err) => Err(Self::webdav_error(err)),
        }
    }

    pub async fn update_webdav_info(
        url: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<()> {
        let client = Self::build_client(url.into(), username.into(), password.into())?;
        client.list("/", Depth::Number(1)).await.map_err(Self::webdav_error)?;
        Self::ensure_backup_dir(&client).await
    }

    pub async fn list_file() -> Result<Vec<ListFile>> {
        let client = Self::connect()?;
        Self::ensure_backup_dir(&client).await?;
        let path = format!("{BACKUP_DIR}/");
        let files = client
            .list(&path, Depth::Number(1))
            .await
            .map_err(Self::webdav_error)?
            .into_iter()
            .filter_map(|entity| match entity {
                ListEntity::File(file) => Some(file),
                _ => None,
            })
            .collect();
        Ok(files)
    }

    pub async fn download_file(webdav_file_name: &str, storage_path: &Path) -> Result<()> {
        let client = Self::connect()?;
        let path = format!("{BACKUP_DIR}/{webdav_file_name}");
        let response = client.get(&path).await.map_err(Self::webdav_error)?;
        let content = response
            .bytes()
            .await
            .map_err(|err| Self::network_error("read response body", err))?;
        fs::write(storage_path, &content)?;
        Ok(())
    }

    pub async fn upload_file(file_path: &Path, webdav_file_name: &str) -> Result<()> {
        let client = Self::connect()?;
        Self::ensure_backup_dir(&client).await?;
        let web_dav_path = format!("{BACKUP_DIR}/{webdav_file_name}");
        client
            .put(&web_dav_path, fs::read(file_path)?)
            .await
            .map_err(Self::webdav_error)?;
        Ok(())
    }

    pub async fn delete_file(file_name: String) -> Result<()> {
        let client = Self::connect()?;
        let path = format!("{BACKUP_DIR}/{file_name}");
        client.delete(&path).await.map_err(Self::webdav_error)?;
        Ok(())
    }
}

/// cargo test -- --show-output test_webdav
#[tokio::test]
#[ignore = "requires network access and live WebDAV credentials"]
async fn test_webdav() -> Result<()> {
    let client = WebDav::build_client(
        "https://dav.jianguoyun.com/dav/".to_string(),
        "test".to_string(),
        "test".to_string(),
    )?;
    let files = client
        .list(&format!("{BACKUP_DIR}/"), Depth::Number(1))
        .await?
        .into_iter()
        .filter_map(|entity| match entity {
            ListEntity::File(file) => Some(file),
            _ => None,
        })
        .collect::<Vec<ListFile>>();
    for file in files {
        println!("file: {file:?}");
    }
    Ok(())
}

#[test]
fn build_client_should_strip_trailing_slash_from_host() {
    let client = WebDav::build_client(
        "https://dav.example.com/dav/".to_string(),
        "user".to_string(),
        "password".to_string(),
    )
    .unwrap();

    assert_eq!(client.host, "https://dav.example.com/dav");
}

#[test]
fn client_from_options_should_return_error_when_config_missing() {
    let err = WebDav::client_from_options(None, None, None).unwrap_err();
    assert_eq!(err.to_string(), "webdav_config_missing");
}

#[cfg(test)]
fn status_error(response_code: u16) -> reqwest_dav::Error {
    reqwest_dav::Error::Decode(reqwest_dav::DecodeError::StatusMismatched(
        reqwest_dav::StatusMismatchedError {
            response_code,
            expected_code: 207,
        },
    ))
}

#[cfg(test)]
fn server_error(response_code: u16) -> reqwest_dav::Error {
    reqwest_dav::Error::Decode(reqwest_dav::DecodeError::Server(reqwest_dav::ServerError {
        response_code,
        exception: String::new(),
        message: String::new(),
    }))
}

#[test]
fn webdav_error_helpers_should_classify_statuses() {
    assert!(WebDav::is_missing_collection(&status_error(404)));
    assert!(WebDav::is_missing_collection(&status_error(409)));
    assert!(!WebDav::is_missing_collection(&status_error(401)));

    assert!(WebDav::is_method_not_allowed(&server_error(405)));
    assert!(!WebDav::is_method_not_allowed(&server_error(500)));
}

#[test]
fn classify_error_should_map_response_codes() {
    assert_eq!(WebDav::classify_error(&status_error(401)), WebDavErrorKind::Auth);
    assert_eq!(WebDav::classify_error(&server_error(401)), WebDavErrorKind::Auth);
    assert_eq!(WebDav::classify_error(&status_error(403)), WebDavErrorKind::Forbidden);
    assert_eq!(WebDav::classify_error(&status_error(404)), WebDavErrorKind::NotFound);
    assert_eq!(WebDav::classify_error(&server_error(409)), WebDavErrorKind::Conflict);
    assert_eq!(WebDav::classify_error(&server_error(503)), WebDavErrorKind::Server);
    assert_eq!(WebDav::classify_error(&status_error(302)), WebDavErrorKind::Unknown);
    assert_eq!(
        WebDav::classify_error(&reqwest_dav::Error::MissingAuthContext),
        WebDavErrorKind::Auth
    );

    let partial = reqwest_dav::Error::Partial(reqwest_dav::MultiStatus {
        responses: vec![reqwest_dav::HrefStatus {
            href: "/backup.zip".to_string(),
            status: 403,
        }],
    });
    assert_eq!(WebDav::classify_error(&partial), WebDavErrorKind::Forbidden);
}
