use ::kube::config::Kubeconfig;

use crate::{ContextEntry, Source};

/// The kubeconfig's contexts, sorted by name. Pure: no network, no files.
///
/// `current-context` is only marked. A later duplicate of a name is dropped,
/// because the name is the identity (`ContextId`).
pub fn contexts(kubeconfig: &Kubeconfig) -> Vec<ContextEntry> {
    let mut entries: Vec<_> = kubeconfig
        .contexts
        .iter()
        .map(|named| {
            let context = named.context.as_ref();
            ContextEntry {
                name: named.name.clone(),
                cluster: context.map(|c| c.cluster.clone()).unwrap_or_default(),
                namespace: context
                    .and_then(|c| c.namespace.clone())
                    .filter(|namespace| !namespace.is_empty())
                    .unwrap_or_else(|| "default".into()),
                source: Source::Kubeconfig,
                current: kubeconfig.current_context.as_deref() == Some(named.name.as_str()),
            }
        })
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name)); // stable: first duplicate stays first
    entries.dedup_by(|later, first| later.name == first.name);
    entries
}
