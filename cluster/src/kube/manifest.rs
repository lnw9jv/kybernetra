//! One object of any kind: read whole for the YAML view, and an edit of it
//! tried out. Nothing here can change an object; every PUT is a dry run.

use ::kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, PostParams, Request};
use ::kube::core::Status;
use ::kube::{Client, Error};
use k8s_openapi::serde_json::{self, Value};
use kybernetra::logs::clean;
use kybernetra::manifest::{DraftError, Manifest, Review};
use kybernetra::session::Failure;
use kybernetra::topology::{ObjectRef, TopologyError};
use tokio::time::Instant;

use super::discovery::retried;
use super::{READ_DEADLINE, classify};
use crate::manifest::{FIELD_MANAGER, check, is_secret, notes, render, whole};

/// How often a dry run is sent again when only the object's status moved.
const CONFLICT_RETRIES: usize = 3;
/// The most of the server's own words that is shown.
const MAX_REASON_BYTES: usize = 2048;

/// The fields of a Secret, besides its keys, that a refusal may name.
const SECRET_FIELDS: [&str; 10] = [
    "data",
    "immutable",
    "type",
    "metadata",
    "metadata.annotations",
    "metadata.finalizers",
    "metadata.labels",
    "metadata.name",
    "metadata.ownerReferences",
    "metadata.resourceVersion",
];
/// The reasons Kubernetes gives for a field.
const FIELD_REASONS: [&str; 9] = [
    "FieldValueDuplicate",
    "FieldValueForbidden",
    "FieldValueInvalid",
    "FieldValueNotFound",
    "FieldValueNotSupported",
    "FieldValueRequired",
    "FieldValueTooLong",
    "FieldValueTooMany",
    "FieldValueTypeInvalid",
];

/// Reads `object`, refusing another one that has its name now.
pub async fn manifest(client: &Client, object: &ObjectRef) -> Result<Manifest, TopologyError> {
    Ok(render(read(client, object).await?)?)
}

/// What the server would store if `draft`, an edit of `base`, were sent.
pub async fn dry_run(
    client: &Client,
    object: &ObjectRef,
    base: &Manifest,
    draft: &str,
) -> Result<Review, DraftError> {
    let draft = check(&base.text, draft)?;
    let (api, place) = api(client, object);
    for _ in 0..=CONFLICT_RETRIES {
        let live = read(client, object).await?;
        // A status or version that moved is no news to the user; the text is.
        let now = render(live.clone())?;
        if now.text != base.text {
            return Err(DraftError::Changed(now));
        }
        let body = serde_json::to_vec(&whole(draft.clone(), &live))
            .map_err(|_| Failure::Unavailable("this draft could not be sent".into()))?;
        let request = || put_dry_run(client, &api, &object.name, body.clone());
        let after = match retried(Instant::now() + READ_DEADLINE, request).await {
            Some(Ok(after)) => after,
            Some(Err(Error::Api(mut status))) => match status.code {
                409 => continue,
                404 => return Err(TopologyError::Missing.into()),
                405 => {
                    let text = "this kind cannot be changed one object at a time";
                    return Err(Failure::Unavailable(text.into()).into());
                }
                400 | 402 | 403 | 406..=428 | 430..=500 => {
                    let reason = refusal(&status, &live, &draft, &place);
                    return Err(DraftError::Rejected(reason));
                }
                _ => {
                    if is_secret(&live) {
                        status.reason.clear();
                    }
                    return Err(classify(&Error::Api(status), "").into());
                }
            },
            Some(Err(err)) => return Err(classify(&err, &format!("update {place}")).into()),
            None => return Err(Failure::Disconnected("request timed out".into()).into()),
        };
        return Ok(Review {
            after: render(after)?,
            notes: notes(&live),
        });
    }
    let text = "the object keeps changing on the server; try again";
    Err(Failure::Unavailable(text.into()).into())
}

async fn put_dry_run(
    client: &Client,
    api: &Api<DynamicObject>,
    name: &str,
    body: Vec<u8>,
) -> Result<Value, Error> {
    let params = PostParams {
        dry_run: true,
        field_manager: Some(FIELD_MANAGER.into()),
    };
    let mut request = Request::new(api.resource_url())
        .replace(name, &params, body)
        .map_err(Error::BuildRequest)?;
    // `PostParams` has no such field. Without it a misspelt one is dropped.
    if let Ok(uri) = format!("{}&fieldValidation=Strict", request.uri()).parse() {
        *request.uri_mut() = uri;
    }
    client.request(request).await
}

/// The server's words, which may quote the object: for a Secret only which
/// field is wrong, and how. A webhook fills those in too, so only known ones.
fn refusal(status: &Status, live: &Value, draft: &Value, place: &str) -> String {
    let text = if is_secret(live) {
        let known = |field: &str| {
            let key = field
                .strip_prefix("data[")
                .and_then(|rest| rest.strip_suffix(']'));
            SECRET_FIELDS.contains(&field)
                || key.is_some_and(|key| {
                    [live, draft]
                        .iter()
                        .any(|object| object["data"].get(key).is_some())
                })
        };
        let causes = status.details.iter().flat_map(|details| &details.causes);
        let fields: Vec<_> = causes
            // An admission policy sends one that names no field.
            .filter(|cause| known(&cause.field))
            .map(|cause| {
                let reason = FIELD_REASONS.iter().find(|known| **known == cause.reason);
                format!("{}: {}", cause.field, reason.unwrap_or(&"refused"))
            })
            .collect();
        match (fields.is_empty(), status.code) {
            (false, _) => fields.join(", "),
            // RBAC and a webhook may answer alike, and only the text tells.
            (true, 403) => {
                format!("not allowed to update {place}, or a policy forbids this change")
            }
            (true, code) => format!("HTTP {code}"),
        }
    } else {
        status.message.replace('\n', " ")
    };
    let mut text = clean(&text);
    text.truncate(text.floor_char_boundary(MAX_REASON_BYTES));
    text
}

/// An empty namespace means a cluster-scoped kind. The text names the place.
fn api(client: &Client, object: &ObjectRef) -> (Api<DynamicObject>, String) {
    let resource = &object.resource;
    let gvk = GroupVersionKind::gvk(&resource.group, &resource.version, &resource.kind);
    let kind = ApiResource::from_gvk_with_plural(&gvk, &resource.plural);
    if resource.namespaced {
        (
            Api::namespaced_with(client.clone(), &object.namespace, &kind),
            format!("{} in {}", resource.plural, object.namespace),
        )
    } else {
        (
            Api::all_with(client.clone(), &kind),
            resource.plural.clone(),
        )
    }
}

async fn read(client: &Client, object: &ObjectRef) -> Result<Value, TopologyError> {
    crate::validate_source(object)?;
    let (api, place) = api(client, object);
    let request = || api.get_opt(&object.name);
    let found = match retried(Instant::now() + READ_DEADLINE, request).await {
        Some(Ok(found)) => found.ok_or(TopologyError::Missing)?,
        Some(Err(Error::Api(status))) if status.code == 405 => {
            let text = "this kind cannot be read one object at a time";
            return Err(Failure::Unavailable(text.into()).into());
        }
        Some(Err(err)) => return Err(classify(&err, &format!("read {place}")).into()),
        None => return Err(Failure::Disconnected("request timed out".into()).into()),
    };
    if found.metadata.uid.as_deref() != Some(object.uid.as_str()) {
        return Err(TopologyError::Replaced);
    }
    serde_json::to_value(found)
        .map_err(|_| Failure::Unavailable("this object could not be read".into()).into())
}
