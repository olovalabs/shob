use anyhow::{Context, Result, ensure};
use oauth2::{AuthorizationCode, CsrfToken};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Duration, timeout},
};
use url::Url;

const PATH: &str = "/shob-mcp-callback";
const MAX_REQUEST: usize = 8192;

pub(super) struct Listener {
    listener: TcpListener,
    redirect: Url,
}
pub(super) struct Callback {
    pub code: AuthorizationCode,
    pub issuer: Option<String>,
}

impl Listener {
    pub async fn bind() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let redirect = Url::parse(&format!("http://{}{PATH}", listener.local_addr()?))?;
        Ok(Self { listener, redirect })
    }
    pub fn redirect(&self) -> &Url {
        &self.redirect
    }
    pub async fn receive(&self, state: &CsrfToken) -> Result<Callback, &'static str> {
        let authority = self
            .listener
            .local_addr()
            .map_err(|_| "MCP callback listener closed.")?
            .to_string();
        for _ in 0..32 {
            let (mut stream, peer) = self
                .listener
                .accept()
                .await
                .map_err(|_| "MCP callback listener closed.")?;
            if !peer.ip().is_loopback() {
                continue;
            }
            let result = timeout(
                Duration::from_secs(2),
                request(&mut stream, &authority, state),
            )
            .await;
            let ok = matches!(result, Ok(Ok(_)));
            let (status, body) = if ok {
                ("200 OK", "Sign-in received. Return to Shob.")
            } else {
                ("400 Bad Request", "Invalid sign-in callback.")
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = timeout(
                Duration::from_secs(1),
                stream.write_all(response.as_bytes()),
            )
            .await;
            if let Ok(Ok(callback)) = result {
                return Ok(callback);
            }
        }
        Err("Too many invalid MCP OAuth callbacks.")
    }
}

pub(super) fn authorization_state(url: &Url) -> Result<CsrfToken> {
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "Invalid authorization URL"
    );
    let mut values = url.query_pairs().filter(|(key, _)| key == "state");
    let (_, state) = values.next().context("Missing OAuth state")?;
    ensure!(
        !state.is_empty() && values.next().is_none(),
        "Invalid OAuth state"
    );
    Ok(CsrfToken::new(state.into_owned()))
}

async fn request(stream: &mut TcpStream, authority: &str, state: &CsrfToken) -> Result<Callback> {
    let mut bytes = [0; MAX_REQUEST];
    let mut used = 0;
    loop {
        let n = stream.read(&mut bytes[used..]).await?;
        ensure!(n != 0, "Incomplete callback");
        used += n;
        if let Some(end) = bytes[..used].windows(4).position(|end| end == b"\r\n\r\n") {
            return parse(std::str::from_utf8(&bytes[..end])?, authority, state);
        }
        ensure!(used < bytes.len(), "Oversized callback");
    }
}

fn parse(request: &str, authority: &str, expected: &CsrfToken) -> Result<Callback> {
    let mut lines = request.split("\r\n");
    let target = lines
        .next()
        .and_then(|line| line.strip_prefix("GET ")?.strip_suffix(" HTTP/1.1"))
        .context("Invalid callback method")?;
    ensure!(
        target.starts_with(&format!("{PATH}?"))
            && !target.contains('#')
            && !target.chars().any(char::is_whitespace),
        "Invalid callback path"
    );
    let mut host = None;
    for line in lines {
        let (name, value) = line.split_once(':').context("Invalid callback header")?;
        if name.eq_ignore_ascii_case("host") {
            ensure!(
                host.replace(value.trim()) == None,
                "Duplicate callback host"
            );
        }
        ensure!(
            !name.eq_ignore_ascii_case("forwarded")
                && !name.to_ascii_lowercase().starts_with("x-forwarded-")
                && !name.eq_ignore_ascii_case("transfer-encoding"),
            "Invalid callback forwarding header"
        );
    }
    ensure!(host == Some(authority), "Wrong callback host");
    let url = Url::parse(&format!("http://{authority}{target}"))?;
    let (mut code, mut state, mut issuer) = (None, None, None);
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "code" => &mut code,
            "state" => &mut state,
            "iss" => &mut issuer,
            "error" => anyhow::bail!("Authorization denied"),
            _ => continue,
        };
        ensure!(
            slot.replace(value.into_owned()).is_none(),
            "Duplicate callback parameter"
        );
    }
    ensure!(
        state.map(CsrfToken::new).as_ref() == Some(expected),
        "Wrong OAuth state"
    );
    let code = code
        .filter(|code| {
            !code.is_empty() && code.len() <= 4096 && !code.chars().any(char::is_control)
        })
        .context("Invalid callback code")?;
    Ok(Callback {
        code: AuthorizationCode::new(code),
        issuer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_rejects_duplicate_state_and_forwarded_or_foreign_host() {
        let state = CsrfToken::new("matching".into());
        let host = "127.0.0.1:7000";
        let request = format!("GET {PATH}?code=fixture&state=matching HTTP/1.1\r\nHost: {host}");
        assert_eq!(
            parse(&request, host, &state).unwrap().code.secret(),
            "fixture"
        );
        for invalid in [
            request.replace("matching", "wrong"),
            request.replace("state=matching", "state=matching&state=matching"),
            request.replace(host, "example.test"),
            format!("{request}\r\nX-Forwarded-Host: example.test"),
        ] {
            assert!(parse(&invalid, host, &state).is_err());
        }
    }
}
