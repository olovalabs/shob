use anyhow::{Context, Result, ensure};
use rmcp::transport::auth::{AuthorizationMetadata, StoredCredentials};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use url::Url;
use zeroize::Zeroizing;

const MAX_RECORD: u64 = 128 * 1024;

pub(super) struct Record {
    pub endpoint: Url,
    pub metadata: AuthorizationMetadata,
    pub credentials: StoredCredentials,
    pub client_secret: Option<Zeroizing<String>>,
}

#[derive(Deserialize)]
struct OwnedRecord {
    endpoint: Url,
    metadata: AuthorizationMetadata,
    credentials: StoredCredentials,
    client_secret: Option<String>,
}

#[derive(Serialize)]
struct RecordRef<'a> {
    endpoint: &'a Url,
    metadata: &'a AuthorizationMetadata,
    credentials: &'a StoredCredentials,
    client_secret: Option<&'a str>,
}

pub(super) struct Store {
    dir: PathBuf,
    key: String,
    endpoint: Url,
}

fn private(meta: &fs::Metadata, directory: bool) -> bool {
    if if directory {
        !meta.is_dir()
    } else {
        !meta.is_file()
    } {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    true
}

impl Store {
    pub fn find(profile: &Path, endpoint: &Url) -> Result<Option<Self>> {
        let dir = profile.join("mcp-oauth");
        match dir.symlink_metadata() {
            Ok(meta) => ensure!(
                private(&meta, true),
                "MCP credential directory is not private"
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        Ok(Some(Self {
            dir,
            key: format!("{:x}", Sha256::digest(endpoint.as_str())),
            endpoint: endpoint.clone(),
        }))
    }

    pub fn open(profile: &Path, endpoint: &Url) -> Result<Self> {
        if let Some(store) = Self::find(profile, endpoint)? {
            return Ok(store);
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(profile.join("mcp-oauth"))?;
        Self::find(profile, endpoint)?.context("Could not initialize MCP credential storage")
    }

    fn options() -> OpenOptions {
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        options
    }

    fn path(&self) -> PathBuf {
        self.dir.join(format!("{}.json", self.key))
    }

    pub fn lock(&self) -> Result<File> {
        let lock = Self::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join(format!("{}.lock", self.key)))?;
        ensure!(
            private(&lock.metadata()?, false),
            "MCP credential lock is not private"
        );
        lock.try_lock()
            .context("Another process is managing this MCP login")?;
        Ok(lock)
    }

    pub fn load(&self) -> Result<Option<Record>> {
        let file = match Self::options().read(true).open(self.path()) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            private(&file.metadata()?, false),
            "MCP credential file is not private"
        );
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_RECORD,
            "Oversized MCP credential record"
        );
        let OwnedRecord {
            endpoint,
            metadata,
            credentials,
            client_secret,
        } = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Invalid MCP credential record"))?;
        ensure!(endpoint == self.endpoint, "Wrong MCP credential resource");
        Ok(Some(Record {
            endpoint,
            metadata,
            credentials,
            client_secret: client_secret.map(Zeroizing::new),
        }))
    }

    pub fn save(&self, record: &Record) -> Result<()> {
        ensure!(
            record.endpoint == self.endpoint,
            "Wrong MCP credential resource"
        );
        let bytes = Zeroizing::new(
            serde_json::to_vec(&RecordRef {
                endpoint: &record.endpoint,
                metadata: &record.metadata,
                credentials: &record.credentials,
                client_secret: record.client_secret.as_ref().map(|secret| secret.as_str()),
            })
            .map_err(|_| anyhow::anyhow!("Could not serialize MCP credentials"))?,
        );
        ensure!(
            bytes.len() as u64 <= MAX_RECORD,
            "Oversized MCP credential record"
        );
        let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(self.path()).map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        match fs::remove_file(self.path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}
