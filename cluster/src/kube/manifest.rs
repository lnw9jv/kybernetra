//! One object of any kind: read whole for the YAML view, and an edit of it
//! tried out or applied. [`apply`] is all in this app that changes a cluster.

use ::kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, PostParams, Request};
use ::kube::core::Status;
use ::kube::{Client, Error};
use k8s_openapi::serde_json::{self, Value};
use kybernetra::cluster::Revision;
use kybernetra::logs::clean;
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Review};
use kybernetra::session::Failure;
use kybernetra::topology::{ObjectRef, TopologyError};
use tokio::time::Instant;

use super::discovery::retried;
use super::{READ_DEADLINE, classify, is_auth_failure};
use crate::manifest::{FIELD_MANAGER, check, is_secret, notes, render, whole};
use crate::policy::Policy;

/// How often an edit is sent again when only the object's status moved.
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
    policy: &Policy,
    revision: &Revision,
) -> Result<Review, DraftError> {
    match send(client, object, base, draft, true, policy, revision).await {
        Ok((after, live)) => Ok(Review {
            after: render(after)?,
            notes: notes(&live),
        }),
        Err(ApplyError::Draft(error) | ApplyError::Lost { why: error, .. }) => Err(error),
    }
}

/// Stores `draft`, an edit of `base`, and returns the object as stored.
pub async fn apply(
    client: &Client,
    object: &ObjectRef,
    base: &Manifest,
    draft: &str,
    policy: &Policy,
    revision: &Revision,
) -> Result<Manifest, ApplyError> {
    let (after, _) = send(client, object, base, draft, false, policy, revision).await?;
    render(after).map_err(|failure| ApplyError::Lost {
        why: failure.into(),
        now: None,
    })
}

/// Sends `draft` while the object still reads as `base`. Returns the server's
/// answer, and the object it was sent against.
async fn send(
    client: &Client,
    object: &ObjectRef,
    base: &Manifest,
    draft: &str,
    dry_run: bool,
    policy: &Policy,
    revision: &Revision,
) -> Result<(Value, Value), ApplyError> {
    let draft = check(&base.text, draft)?;
    let (api, place) = api(client, object);
    let mut conflict: Option<(Value, Box<Status>)> = None;
    for sent in 0.. {
        let live = read(client, object).await?;
        // A status or version that moved is no news to the user; the text is.
        let now = render(live.clone())?;
        if now.text != base.text {
            return Err(DraftError::Changed(now).into());
        }
        // The version did not move, so it was refused for something else.
        if let Some((version, status)) = conflict.take()
            && version == live["metadata"]["resourceVersion"]
        {
            return Err(refused(status, &live, &draft, &place).into());
        }
        if sent > CONFLICT_RETRIES {
            break; // only after that read, which may tell why
        }
        // Sent without one, a write would go over whatever is there by then.
        if live["metadata"]["resourceVersion"]
            .as_str()
            .is_none_or(str::is_empty)
        {
            let text = "the server gave no version of this object, so an edit is not safe";
            return Err(Failure::Unavailable(text.into()).into());
        }
        let body = serde_json::to_vec(&whole(draft.clone(), &live))
            .map_err(|_| Failure::Unavailable("this draft could not be sent".into()))?;
        let request = || async {
            if let Err(access) = policy.still(revision) {
                return Ok(Err(access));
            }
            put(client, &api, &object.name, body.clone(), dry_run)
                .await
                .map(Ok)
        };
        let deadline = Instant::now() + READ_DEADLINE;
        let answer = if dry_run {
            retried(deadline, request).await
        } else {
            // Once: a write whose answer was bad may have been stored.
            tokio::time::timeout_at(deadline, request()).await.ok()
        };
        let answer = match answer {
            Some(Ok(Err(access))) => return Err(DraftError::ReadOnly(access).into()),
            Some(Ok(Ok(after))) => Some(Ok(after)),
            Some(Err(err)) => Some(Err(err)),
            None => None,
        };
        let lost = !dry_run && is_unclear(&answer);
        let why = match answer {
            Some(Ok(after)) if is_same(&after, &live) => return Ok((after, live)),
            Some(Ok(_)) => Failure::Unavailable("the answer was not this object".into()).into(),
            // Not stored. Whether for its version, the next read tells.
            Some(Err(Error::Api(status))) if status.code == 409 => {
                conflict = Some((live["metadata"]["resourceVersion"].clone(), status));
                continue;
            }
            Some(Err(Error::Api(status))) => refused(status, &live, &draft, &place),
            Some(Err(err)) => classify(&err, &format!("update {place}")).into(),
            None => Failure::Disconnected("request timed out".into()).into(),
        };
        return Err(if lost {
            let now = manifest(client, object).await.ok();
            ApplyError::Lost { why, now }
        } else {
            why.into()
        });
    }
    let text = "the object keeps changing on the server; try again";
    Err(Failure::Unavailable(text.into()).into())
}

/// Whether an answer is the object that was sent.
fn is_same(answer: &Value, sent: &Value) -> bool {
    [
        "/apiVersion",
        "/kind",
        "/metadata/name",
        "/metadata/namespace",
        "/metadata/uid",
    ]
    .iter()
    .all(|field| answer.pointer(field) == sent.pointer(field))
}

/// Whether a write that did not return the object may have been stored.
fn is_unclear(answer: &Option<Result<Value, Error>>) -> bool {
    match answer {
        Some(Ok(_)) => true,
        Some(Err(Error::Api(status))) => !(400..500).contains(&status.code) || status.code == 408,
        // Without credentials nothing was sent.
        Some(Err(err)) => !is_auth_failure(err),
        None => true,
    }
}

fn refused(mut status: Box<Status>, live: &Value, draft: &Value, place: &str) -> DraftError {
    match status.code {
        404 => TopologyError::Missing.into(),
        405 => {
            let text = "this kind cannot be changed one object at a time";
            Failure::Unavailable(text.into()).into()
        }
        400 | 402 | 403 | 406..=428 | 430..=500 => {
            DraftError::Rejected(refusal(&status, live, draft, place))
        }
        _ => {
            if is_secret(live) {
                status.reason.clear();
            }
            classify(&Error::Api(status), "").into()
        }
    }
}

async fn put(
    client: &Client,
    api: &Api<DynamicObject>,
    name: &str,
    body: Vec<u8>,
    dry_run: bool,
) -> Result<Value, Error> {
    let params = PostParams {
        dry_run,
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
