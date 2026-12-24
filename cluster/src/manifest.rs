//! Turns an object as the API returned it into the text the YAML view shows.

use std::fmt;

use k8s_openapi::ByteString;
use k8s_openapi::serde::de::{
    Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use k8s_openapi::serde_json::{self, Value};
use kybernetra::logs::clean;
use kybernetra::manifest::{DraftError, Manifest};
use kybernetra::session::Failure;
use serde_saphyr::{SerializerOptions, Spanned};

/// Metadata only the server sets. It is noise to a reader and may not be edited.
const SERVER_METADATA: [&str; 6] = [
    "creationTimestamp",
    "generation",
    "managedFields",
    "resourceVersion",
    "selfLink",
    "uid",
];

pub(crate) fn render(mut object: Value) -> Result<Manifest, Failure> {
    if let Some(fields) = object.as_object_mut() {
        fields.remove("status");
    }
    if let Some(metadata) = object.get_mut("metadata").and_then(Value::as_object_mut) {
        for field in SERVER_METADATA {
            metadata.remove(field);
        }
    }
    // As kubectl prints it. A feature of another crate decides otherwise
    // whether serde_json keeps the order it read.
    object.sort_all_objects();
    let text = yaml(&object)?;
    let masked = if is_secret(&object) {
        mask(&mut object);
        Some(yaml(&object)?)
    } else {
        None
    };
    Ok(Manifest { text, masked })
}

pub(crate) fn is_secret(object: &Value) -> bool {
    object["apiVersion"] == "v1" && object["kind"] == "Secret"
}

fn yaml(object: &Value) -> Result<String, Failure> {
    // Folding would spread a small change over a whole paragraph.
    let mut options = SerializerOptions::default();
    options.min_fold_chars = usize::MAX;
    options.folded_wrap_chars = usize::MAX;
    serde_saphyr::to_string_with_options(object, options)
        .map_err(|_| Failure::Unavailable("this object could not be written as YAML".into()))
}

fn mask(secret: &mut Value) {
    // `stringData` is write-only: the API never returns it.
    for value in secret
        .get_mut("data")
        .and_then(Value::as_object_mut)
        .into_iter()
        .flat_map(|data| data.values_mut())
    {
        let text = value.as_str().unwrap_or_default();
        let padding = text.bytes().rev().take_while(|b| *b == b'=').count();
        let bytes = (text.len() / 4 * 3).saturating_sub(padding);
        *value = format!("<hidden, {bytes} bytes>").into();
    }
    // kubectl, kapp and others keep a copy of the whole object in one of these.
    for note in secret
        .pointer_mut("/metadata/annotations")
        .and_then(Value::as_object_mut)
        .into_iter()
        .flat_map(|notes| notes.values_mut())
    {
        *note = "<hidden>".into();
    }
}

fn reading() -> serde_saphyr::Options {
    let mut options = serde_saphyr::Options::default();
    // As kubectl reads them: `defaultMode: 0644` is 420.
    options.legacy_octal_numbers = true;
    options.with_snippet = false;
    options
}

/// `draft` as an object, if it may be sent as an edit of `base`.
pub(crate) fn check(base: &str, draft: &str) -> Result<Value, DraftError> {
    let invalid = |reason: String| DraftError::Invalid { line: None, reason };
    let base: Value = serde_saphyr::from_str(base)
        .map_err(|_| Failure::Unavailable("this object could not be read as YAML".into()))?;
    let text = draft;
    let draft: Value = serde_saphyr::from_str_with_options(text, reading()).map_err(|error| {
        // The parser may quote what it stumbled over.
        let reason = if is_secret(&base) {
            "this is not valid YAML".into()
        } else {
            // Without advice to programmers, or the place, which is told apart.
            let text = error.to_string();
            let end = [", set DuplicateKeyPolicy", " at line ", "\n"]
                .iter()
                .filter_map(|tail| text.find(tail))
                .min();
            text[..end.unwrap_or(text.len())].into()
        };
        let line = error.location().map(|at| at.line());
        DraftError::Invalid { line, reason }
    })?;
    // Reading with places takes more stack for each level than a worker thread
    // has to spare.
    let line = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(32 << 20)
            .spawn_scoped(scope, || {
                let root = serde_saphyr::from_str_with_options(text, reading()).ok()?;
                Some(rounded(&root, text))
            })
            .ok()?
            .join()
            .ok()?
    })
    .ok_or_else(|| Failure::Unavailable("this draft could not be checked".into()))?;
    if line.is_some() {
        let reason =
            "this whole number is too large to be sent exactly, or starts with a zero".into();
        return Err(DraftError::Invalid { line, reason });
    }
    if !draft.is_object() {
        return Err(invalid("the draft must be one object".into()));
    }
    for field in [
        "/apiVersion",
        "/kind",
        "/metadata/name",
        "/metadata/namespace",
    ] {
        if draft.pointer(field) != base.pointer(field) {
            let name = field[1..].replace('/', ".");
            return Err(invalid(format!("{name} cannot be changed")));
        }
    }
    if is_secret(&base)
        && let Some((key, _)) = draft["data"]
            .as_object()
            .into_iter()
            .flatten()
            .find(|(_, value)| !is_base64(value))
    {
        return Err(invalid(format!("data.{key} is not base64")));
    }
    let server = SERVER_METADATA
        .iter()
        .find(|field| draft["metadata"].get(**field).is_some())
        .map(|field| format!("metadata.{field}"));
    let status = draft.get("status").is_some().then(|| "status".to_owned());
    match server.or(status) {
        Some(name) => Err(invalid(format!("{name} is set by the server; remove it"))),
        None => Ok(draft),
    }
}

/// A YAML node, as far as finding its floats takes.
enum Node {
    Float(f64),
    Many(Vec<Spanned<Node>>),
    Other,
}

/// From 2^53 on, a float may stand for more than one whole number.
const EXACT: f64 = 9_007_199_254_740_992.0;

/// The line of a whole number that was read as a float and may have lost digits.
fn rounded(node: &Spanned<Node>, text: &str) -> Option<u64> {
    match &node.value {
        Node::Float(value) if value.abs() >= EXACT => {
            let span = node.defined.span();
            let start = usize::try_from(span.byte_offset()?).ok()?;
            let end = start + usize::try_from(span.byte_len()?).ok()?;
            let whole = !text.get(start..end)?.contains(['.', 'e', 'E']);
            whole.then(|| node.defined.line())
        }
        Node::Many(nodes) => nodes.iter().find_map(|node| rounded(node, text)),
        Node::Float(_) | Node::Other => None,
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;
        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = Node;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any YAML node")
            }

            fn visit_f64<E>(self, value: f64) -> Result<Node, E> {
                Ok(Node::Float(value))
            }

            fn visit_bool<E>(self, _: bool) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_str<E>(self, _: &str) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_unit<E>(self) -> Result<Node, E> {
                Ok(Node::Other)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
                let mut nodes = Vec::new();
                while let Some(node) = seq.next_element()? {
                    nodes.push(node);
                }
                Ok(Node::Many(nodes))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
                let mut nodes = Vec::new();
                while let Some((_, node)) = map.next_entry::<IgnoredAny, _>()? {
                    nodes.push(node);
                }
                Ok(Node::Many(nodes))
            }
        }
        deserializer.deserialize_any(NodeVisitor)
    }
}

/// Whether the API takes `value` in a Secret's `data`.
fn is_base64(value: &Value) -> bool {
    let bare = match value {
        Value::String(text) => text.replace(['\r', '\n'], ""),
        other => return other.is_null(),
    };
    serde_json::from_value::<ByteString>(bare.into()).is_ok()
}

/// `draft` with everything its text left out put back from `live`.
pub(crate) fn whole(mut draft: Value, live: &Value) -> Value {
    for field in SERVER_METADATA {
        if let Some(value) = live["metadata"].get(field) {
            draft["metadata"][field] = value.clone();
        }
    }
    if let Some(status) = live.get("status") {
        draft["status"] = status.clone();
    }
    draft
}

/// Who may undo an edit of `live`: its controller, and tools that manage it.
pub(crate) fn notes(live: &Value) -> Vec<String> {
    let list = |field: &str| live["metadata"][field].as_array().into_iter().flatten();
    let text = |value: &Value| clean(value.as_str().unwrap_or_default());
    let controller = list("ownerReferences")
        .find(|owner| owner["controller"] == true)
        .map(|owner| {
            let (kind, name) = (text(&owner["kind"]), text(&owner["name"]));
            format!("{kind} {name} controls this object and may undo the edit.")
        });
    let mut managers: Vec<String> = list("managedFields")
        .filter(|entry| entry["subresource"].as_str().unwrap_or_default().is_empty())
        .map(|entry| text(&entry["manager"]))
        // People, this app, and Kubernetes itself.
        .filter(|name| {
            !name.starts_with("kubectl-")
                && !KUBERNETES.contains(&name.as_str())
                && name != FIELD_MANAGER
                && !name.is_empty()
        })
        .collect();
    managers.sort();
    managers.dedup();
    let managers = (!managers.is_empty()).then(|| {
        format!(
            "Also managed by {}, which may undo the edit.",
            managers.join(", ")
        )
    });
    controller.into_iter().chain(managers).collect()
}

/// Managers that are Kubernetes itself or act for a person. `kubectl` also adds
/// its command to the name, as in `kubectl-edit`.
const KUBERNETES: [&str; 7] = [
    "kube-apiserver",
    "kube-controller-manager",
    "kube-proxy",
    "kube-scheduler",
    "kubeadm",
    "kubectl",
    "kubelet",
];

/// The name this app's changes are recorded under.
pub(crate) const FIELD_MANAGER: &str = "kybernetra";
