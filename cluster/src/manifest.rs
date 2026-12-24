//! Turns an object as the API returned it into the text the YAML view shows.

use k8s_openapi::serde_json::Value;
use kybernetra::manifest::Manifest;
use kybernetra::session::Failure;
use serde_saphyr::SerializerOptions;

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
    let is_secret = object["apiVersion"] == "v1" && object["kind"] == "Secret";
    let masked = if is_secret {
        mask(&mut object);
        Some(yaml(&object)?)
    } else {
        None
    };
    Ok(Manifest { text, masked })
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
