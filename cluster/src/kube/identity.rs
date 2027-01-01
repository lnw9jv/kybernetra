//! Which cluster a connection reaches, and the fingerprint of its endpoint.

use std::fmt::Write as _;

use ::kube::api::Api;
use ::kube::{Client, Config};
use k8s_openapi::api::core::v1::Namespace;
use kybernetra::cluster::{ClusterId, EndpointId, Identity};
use ring::digest::{Context, SHA256};

use super::REQUEST_TIMEOUT;

pub const NO_TLS_TEXT: &str = "the server is reached without TLS";
pub const UNVERIFIED_TEXT: &str = "TLS verification is turned off for this cluster";
pub const REFUSED_TEXT: &str = "the kube-system namespace may not be read";
pub const UNREAD_TEXT: &str = "the kube-system namespace could not be read";
pub const OTHER_TEXT: &str = "the server did not answer with the kube-system namespace";
pub const NO_UID_TEXT: &str = "the kube-system namespace has no valid UID";

const NAMESPACE: &str = "kube-system";
const FINGERPRINT_VERSION: &[u8] = b"kybernetra-endpoint-v1";

/// A digest of how `config` reaches and verifies the cluster. It tells a move,
/// not a cluster: see `docs/decisions/cluster-identity.md` for its input.
pub fn endpoint(config: &Config) -> Result<EndpointId, &'static str> {
    if config.cluster_url.scheme_str() != Some("https") {
        return Err(NO_TLS_TEXT);
    }
    if config.accept_invalid_certs {
        return Err(UNVERIFIED_TEXT);
    }
    let host = config
        .cluster_url
        .host()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let port = config.cluster_url.port_u16().unwrap_or(443).to_string();
    let path = config.cluster_url.path().trim_end_matches('/');
    let tls_name = config
        .tls_server_name
        .as_deref()
        .unwrap_or(&host)
        .to_ascii_lowercase();
    let mut digest = Context::new(&SHA256);
    field(&mut digest, FINGERPRINT_VERSION);
    field(&mut digest, host.as_bytes());
    field(&mut digest, port.as_bytes());
    field(&mut digest, path.as_bytes());
    field(&mut digest, tls_name.as_bytes());
    let mut certs = config.root_cert.clone().unwrap_or_default();
    certs.sort();
    certs.dedup();
    for cert in &certs {
        field(&mut digest, cert);
    }
    let hex = hex(digest.finish().as_ref());
    Ok(EndpointId::new(format!("sha256:{hex}")))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn field(digest: &mut Context, bytes: &[u8]) {
    digest.update(&(bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
}

/// Which cluster `client` reaches, read as the metadata of its `kube-system`
/// Namespace, and the endpoint it was reached through.
pub async fn identity(client: &Client, endpoint: &EndpointId) -> Identity {
    let api: Api<Namespace> = Api::all(client.clone());
    let metadata = match tokio::time::timeout(REQUEST_TIMEOUT, api.get_metadata(NAMESPACE)).await {
        Err(_) => return Identity::Unclear(UNREAD_TEXT),
        Ok(Err(::kube::Error::Api(status))) if status.code == 403 => {
            return Identity::Unclear(REFUSED_TEXT);
        }
        Ok(Err(_)) => return Identity::Unclear(UNREAD_TEXT),
        Ok(Ok(meta)) => meta.metadata,
    };
    if metadata.name.as_deref() != Some(NAMESPACE) {
        return Identity::Unclear(OTHER_TEXT);
    }
    let Some(uid) = metadata.uid.as_deref().filter(|uid| valid_uid(uid)) else {
        return Identity::Unclear(NO_UID_TEXT);
    };
    Identity::Known {
        cluster: ClusterId::new(uid),
        endpoint: endpoint.clone(),
    }
}

/// A valid UID is 1 to 64 ASCII letters, digits or `-`.
fn valid_uid(uid: &str) -> bool {
    (1..=64).contains(&uid.len())
        && uid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}
