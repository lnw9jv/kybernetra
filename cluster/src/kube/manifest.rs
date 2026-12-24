//! One object of any kind, read whole for the YAML view.

use ::kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind};
use ::kube::{Client, Error};
use k8s_openapi::serde_json;
use kybernetra::manifest::Manifest;
use kybernetra::session::Failure;
use kybernetra::topology::{ObjectRef, TopologyError};
use tokio::time::Instant;

use super::discovery::retried;
use super::{READ_DEADLINE, classify};
use crate::manifest::render;

/// Reads `object`, refusing another one that has its name now. An empty
/// namespace means a cluster-scoped kind.
pub async fn manifest(client: &Client, object: &ObjectRef) -> Result<Manifest, TopologyError> {
    crate::validate_source(object)?;
    let resource = &object.resource;
    let gvk = GroupVersionKind::gvk(&resource.group, &resource.version, &resource.kind);
    let kind = ApiResource::from_gvk_with_plural(&gvk, &resource.plural);
    let (api, action) = if resource.namespaced {
        (
            Api::<DynamicObject>::namespaced_with(client.clone(), &object.namespace, &kind),
            format!("read {} in {}", resource.plural, object.namespace),
        )
    } else {
        (
            Api::all_with(client.clone(), &kind),
            format!("read {}", resource.plural),
        )
    };
    let request = || api.get_opt(&object.name);
    let found = match retried(Instant::now() + READ_DEADLINE, request).await {
        Some(Ok(found)) => found.ok_or(TopologyError::Missing)?,
        Some(Err(Error::Api(status))) if status.code == 405 => {
            let text = "this kind cannot be read one object at a time";
            return Err(Failure::Unavailable(text.into()).into());
        }
        Some(Err(err)) => return Err(classify(&err, &action).into()),
        None => return Err(Failure::Disconnected("request timed out".into()).into()),
    };
    if found.metadata.uid.as_deref() != Some(object.uid.as_str()) {
        return Err(TopologyError::Replaced);
    }
    let whole = serde_json::to_value(found)
        .map_err(|_| Failure::Unavailable("this object could not be read".into()))?;
    Ok(render(whole)?)
}
