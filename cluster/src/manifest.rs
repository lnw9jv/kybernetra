//! Turns an object as the API returned it into the text the YAML view shows.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use k8s_openapi::ByteString;
use k8s_openapi::serde::de::{
    Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use k8s_openapi::serde_json::{self, Value};
use kybernetra::logs::clean;
use kybernetra::manifest::{DraftError, Manifest};
use kybernetra::session::Failure;
use serde_saphyr::granit_parser::{Event, Parser, ScalarStyle};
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

/// Check scalar values before serde loses their tags or turns an overflowing number into text.
fn leading_zeros(text: &str) -> Result<Cow<'_, str>, DraftError> {
    // A mapping alternates keys and values. A sequence only has values.
    let mut containers: Vec<Option<bool>> = Vec::new();
    let mut key_errors: HashMap<usize, &str> = HashMap::new();
    let mut output = String::new();
    let mut copied = 0;
    for event in Parser::new_from_str(text) {
        let (event, span) = event.map_err(|error| DraftError::Invalid {
            line: Some(error.marker().line() as u64),
            reason: "this is not valid YAML".into(),
        })?;
        // With comments and anchor events off, only collection ends occur between nodes.
        if !event.is_node() {
            containers.pop();
            continue;
        }
        let mut key = false;
        if let Some(Some(next_key)) = containers.last_mut() {
            key = *next_key;
            *next_key = !key;
        }
        match event {
            Event::MappingStart { .. } => containers.push(Some(true)),
            Event::SequenceStart { .. } => containers.push(None),
            _ => {}
        }
        let invalid = |reason: &str| DraftError::Invalid {
            line: Some(span.start.line() as u64),
            reason: reason.into(),
        };
        if !key
            && let Some(id) = event.alias_id()
            && let Some(&reason) = key_errors.get(&id)
        {
            return Err(invalid(reason));
        }
        let Some((raw, style)) = event.scalar() else {
            continue;
        };
        let tag = event.tag().and_then(|tag| tag.core_suffix());
        #[allow(clippy::unneeded_struct_pattern)] // Plain gains fields in granit-parser 3.
        let plain = matches!(style, ScalarStyle::Plain { .. });
        if (key && event.anchor_id().is_none())
            || tag == Some("str")
            || (!plain && tag != Some("float"))
        {
            continue;
        }
        #[allow(clippy::unneeded_struct_pattern)]
        let block = matches!(
            style,
            ScalarStyle::Literal { .. } | ScalarStyle::Folded { .. }
        );
        let raw = if tag == Some("float") {
            raw.trim()
        } else {
            raw
        };
        let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
        if digits.len() < 2 || !digits.starts_with('0') {
            continue;
        }
        let radix = match digits.as_bytes()[1] {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 10,
        };
        let digits = if radix == 10 { digits } else { &digits[2..] };
        let too_large = "this whole number is too large to be sent exactly";
        if tag == Some("float") && (radix != 10 || digits.bytes().all(|b| b.is_ascii_digit())) {
            // Normalize explicit floats before the two parser versions infer different bases.
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return Err(invalid("invalid floating point"));
            }
            let magnitude = u64::from_str_radix(digits, radix).map_err(|_| invalid(too_large))?;
            if magnitude >= EXACT as u64 {
                return Err(invalid(too_large));
            }
            let missing = || invalid("cannot locate the float");
            let mut start = span.start.byte_offset().ok_or_else(missing)?;
            let mut end = span.end.byte_offset().ok_or_else(missing)?;
            if block {
                // Keep the block's indentation and line breaks around the number.
                let body = text.get(start..end).ok_or_else(missing)?;
                start += body.find(raw).ok_or_else(missing)?;
                end = start + raw.len();
            }
            output.push_str(text.get(copied..start).ok_or_else(missing)?);
            if raw.starts_with('-') {
                output.push('-');
            }
            output.push_str(&magnitude.to_string());
            output.push_str(".0");
            copied = end;
            continue;
        }
        let number = digits.replace('_', "");
        // Both parsers keep digits outside an explicit base, such as 0o89, as text.
        if number.is_empty() || !number.chars().all(|c| c.is_digit(radix)) {
            continue;
        }
        let reason = if radix == 10 && number.contains(['8', '9']) {
            "remove the leading zero for a decimal number or quote the value for text"
        } else {
            // A leading zero alone means octal.
            let radix = if radix == 10 { 8 } else { radix };
            if let Ok(magnitude) = u64::from_str_radix(&number, radix)
                && (!raw.starts_with('-') || magnitude <= i64::MIN.unsigned_abs())
            {
                continue;
            }
            too_large
        };
        // An anchored key is text until an alias uses it as a value.
        if key && let Some(id) = event.anchor_id() {
            key_errors.insert(id, reason);
        } else {
            return Err(invalid(reason));
        }
    }
    if copied == 0 {
        return Ok(Cow::Borrowed(text));
    }
    output.push_str(&text[copied..]);
    Ok(Cow::Owned(output))
}

/// `draft` as an object, if it may be sent as an edit of `base`.
pub(crate) fn check(base: &str, draft: &str) -> Result<Value, DraftError> {
    let invalid = |reason: String| DraftError::Invalid { line: None, reason };
    let base: Value = serde_saphyr::from_str(base)
        .map_err(|_| Failure::Unavailable("this object could not be read as YAML".into()))?;
    let normalized = leading_zeros(draft)?;
    let text = normalized.as_ref();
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
            let raw = text.get(start..end)?;
            // In hexadecimal, e and E are digits, not exponent markers.
            let whole = raw.contains("0x") || raw.contains("0X") || !raw.contains(['.', 'e', 'E']);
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
