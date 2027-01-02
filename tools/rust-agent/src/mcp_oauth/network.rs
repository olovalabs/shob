use anyhow::{Context, Result, ensure};
use rmcp::transport::auth::{
    AuthorizationMetadata, OAuthHttpClient, OAuthHttpClientFuture, OAuthHttpRequest,
};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use url::{Host, Url};

const MAX_RESPONSE: usize = 1024 * 1024;

pub(super) struct Network {
    resource: Url,
}

pub(super) fn validate_endpoint(url: &Url) -> Result<()> {
    crate::mcp_config::secure_url(url.as_str()).map(|_| ())
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            if let Some(ip) = ip.to_ipv4_mapped() {
                return public(IpAddr::V4(ip));
            }
            let parts = ip.segments();
            parts[0] & 0xe000 == 0x2000
                && !(parts[0] == 0x2001 && (parts[1] < 0x200 || parts[1] == 0xdb8))
                && parts[0] != 0x2002
        }
    }
}

impl Network {
    pub fn new(resource: &Url) -> Result<Self> {
        validate_endpoint(resource)?;
        Ok(Self {
            resource: resource.clone(),
        })
    }

    fn shape(&self, url: &Url) -> Result<()> {
        ensure!(
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && (url.scheme() == "https"
                    || (url.origin() == self.resource.origin() && url.scheme() == "http")),
            "Unsafe MCP OAuth destination"
        );
        Ok(())
    }

    async fn addresses(&self, url: &Url) -> Result<Vec<SocketAddr>> {
        self.shape(url)?;
        let port = url
            .port_or_known_default()
            .context("Missing OAuth endpoint port")?;
        let host = url.host().context("Missing OAuth endpoint host")?;
        let explicit_local = url.origin() == self.resource.origin()
            && matches!(host, Host::Domain("localhost"))
            || url.origin() == self.resource.origin()
                && match host {
                    Host::Ipv4(ip) => ip.is_loopback(),
                    Host::Ipv6(ip) => ip.is_loopback(),
                    _ => false,
                };
        let addresses = match host {
            Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Domain(host) => tokio::net::lookup_host((host, port))
                .await?
                .take(33)
                .collect(),
        };
        ensure!(
            !addresses.is_empty()
                && addresses.len() <= 32
                && addresses
                    .iter()
                    .all(|addr| public(addr.ip()) || (explicit_local && addr.ip().is_loopback())),
            "Unsafe MCP OAuth address"
        );
        Ok(addresses)
    }

    pub fn check_metadata(&self, meta: &AuthorizationMetadata) -> Result<()> {
        let auth = Url::parse(&meta.authorization_endpoint)?;
        self.shape(&auth)?;
        ensure!(
            auth.scheme() == "https",
            "OAuth authorization requires HTTPS"
        );
        let token = Url::parse(&meta.token_endpoint)?;
        let issuer = meta
            .issuer
            .as_deref()
            .map(Url::parse)
            .transpose()?
            .unwrap_or_else(|| token.clone());
        self.shape(&issuer)?;
        for endpoint in [&meta.token_endpoint, &meta.authorization_endpoint]
            .into_iter()
            .map(String::as_str)
            .chain(meta.registration_endpoint.as_deref())
        {
            let endpoint = Url::parse(endpoint)?;
            self.shape(&endpoint)?;
            ensure!(
                endpoint.origin() == issuer.origin(),
                "OAuth endpoints must share the issuer origin"
            );
        }
        Ok(())
    }

    pub async fn validate_metadata(&self, meta: &AuthorizationMetadata) -> Result<()> {
        self.check_metadata(meta)?;
        for endpoint in [&meta.token_endpoint, &meta.authorization_endpoint]
            .into_iter()
            .map(String::as_str)
            .chain(meta.registration_endpoint.as_deref())
        {
            self.addresses(&Url::parse(endpoint)?).await?;
        }
        Ok(())
    }
}

impl OAuthHttpClient for Network {
    fn execute(&self, request: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(async move {
            let result: Result<_> = async {
                let (parts, body) = request.request.into_parts();
                let url = Url::parse(&parts.uri.to_string())?;
                let addresses = self.addresses(&url).await?;
                ensure!(body.len() <= MAX_RESPONSE, "Oversized OAuth request");
                let mut builder = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(
                        request
                            .timeout
                            .unwrap_or(Duration::from_secs(15))
                            .min(Duration::from_secs(15)),
                    );
                if let Some(Host::Domain(host)) = url.host() {
                    builder = builder.resolve_to_addrs(host, &addresses);
                }
                let mut response = builder
                    .build()?
                    .request(parts.method, url)
                    .headers(parts.headers)
                    .body(body)
                    .send()
                    .await?;
                let status = response.status();
                let headers = std::mem::take(response.headers_mut());
                let mut data = Vec::new();
                while let Some(chunk) = response.chunk().await? {
                    ensure!(
                        data.len() + chunk.len() <= MAX_RESPONSE,
                        "Oversized OAuth response"
                    );
                    data.extend_from_slice(&chunk);
                }
                let mut response = http::Response::new(data);
                *response.status_mut() = status;
                *response.headers_mut() = headers;
                Ok(response)
            }
            .await;
            result.map_err(|_| {
                std::io::Error::other("MCP OAuth request failed or was blocked").into()
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn refuses_private_destinations_and_unbound_loopback() {
        let network = Network::new(&Url::parse("https://example.test/mcp").unwrap()).unwrap();
        for address in [
            "https://127.0.0.1/oauth",
            "https://[::ffff:169.254.169.254]/token",
            "https://192.168.0.1/",
        ] {
            assert!(
                network
                    .addresses(&Url::parse(address).unwrap())
                    .await
                    .is_err()
            );
        }
        let local = Url::parse("http://127.0.0.1:9999/mcp").unwrap();
        let network = Network::new(&local).unwrap();
        assert!(network.addresses(&local).await.is_ok());
        assert!(
            network
                .addresses(&Url::parse("http://127.0.0.1:9998/mcp").unwrap())
                .await
                .is_err()
        );
    }
}
