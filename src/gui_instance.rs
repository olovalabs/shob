use crate::status_bus::peer_is_same_user;
use smol::{Async, future, io::AsyncReadExt};
use std::io::{self, ErrorKind, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

const MAX_TOKEN: usize = 4096;

pub(crate) struct Instance(Async<UnixListener>);

impl Instance {
    pub(crate) fn acquire() -> io::Result<Option<Self>> {
        let dir = crate::paths::data_dir();
        std::fs::create_dir_all(&dir)?;
        let token = std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
        Self::open(&dir.canonicalize()?, &token)
    }

    fn open(dir: &Path, token: &str) -> io::Result<Option<Self>> {
        use sha2::{Digest, Sha256};

        // Abstract sockets disappear on exit, including after a crash.
        let uid = unsafe { libc::getuid() };
        let digest = Sha256::digest(dir.as_os_str().as_encoded_bytes());
        let address = SocketAddr::from_abstract_name(format!("shob-gui-{uid}-{digest:x}"))?;
        match UnixListener::bind_addr(&address) {
            Ok(listener) => Ok(Some(Self(Async::new(listener)?))),
            Err(error) if error.kind() == ErrorKind::AddrInUse => {
                let mut stream = UnixStream::connect_addr(&address)?;
                if !peer_is_same_user(&stream) {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                if token.len() <= MAX_TOKEN {
                    stream.write_all(token.as_bytes())?;
                }
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn next_activation(&self) -> io::Result<Option<String>> {
        loop {
            let (stream, _) = self.0.accept().await?;
            if !peer_is_same_user(stream.get_ref()) {
                continue;
            }
            let mut token = String::new();
            let mut reader = stream.take(MAX_TOKEN as u64 + 1);
            let read = future::race(reader.read_to_string(&mut token), async {
                smol::Timer::after(Duration::from_secs(1)).await;
                Err(ErrorKind::TimedOut.into())
            })
            .await;
            if matches!(read, Ok(0..=MAX_TOKEN)) {
                return Ok((!token.is_empty()).then_some(token));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_activates_the_owner_and_exit_releases_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let open = |token| Instance::open(dir.path(), token).unwrap();
        let owner = open("").unwrap();
        assert!(open("").is_none());
        assert!(open("launcher-token").is_none());
        smol::block_on(async {
            assert_eq!(owner.next_activation().await.unwrap(), None);
            assert_eq!(
                owner.next_activation().await.unwrap().as_deref(),
                Some("launcher-token")
            );
        });
        let other = tempfile::tempdir().unwrap();
        assert!(Instance::open(other.path(), "").unwrap().is_some());
        drop(owner);
        assert!(open("").is_some());
    }
}
