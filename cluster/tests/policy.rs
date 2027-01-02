use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Restriction, Revision};
use kybernetra_cluster::UNKNOWN_TEXT;
use kybernetra_cluster::kube::{
    NO_TLS_TEXT, NO_UID_TEXT, OTHER_TEXT, REFUSED_TEXT, UNREAD_TEXT, UNVERIFIED_TEXT,
};
use kybernetra_cluster::policy::{Remedy, describe, ended, refusal, sentence, short};
use kybernetra_cluster::settings::{DAMAGED_TEXT, Store, UNSURE_TEXT};

fn known(cluster: &str, endpoint: &str) -> Identity {
    Identity::Known {
        cluster: ClusterId::new(cluster),
        endpoint: EndpointId::new(endpoint),
    }
}

fn check(access: &Access, text: &str, remedy: Option<Remedy>, label: Option<&str>, head: &str) {
    let words = describe(access);
    assert_eq!(words.text, text, "{access:?}");
    assert_eq!(words.remedy, remedy, "{access:?}");
    assert_eq!(
        words.remedy.as_ref().map(Remedy::label),
        label,
        "{access:?}"
    );
    assert_eq!(short(access), head, "{access:?}");
    if matches!(access, Access::Writable(_)) {
        assert_eq!(
            refusal(access),
            "This cluster's read-only setting changed in the meantime. Nothing was sent."
        );
    } else {
        assert_eq!(refusal(access), words.text, "{access:?}");
    }
}

#[test]
fn describe_every_access() {
    let revision = Revision::new("rev1");
    check(
        &Access::Checking,
        "Checking which cluster this is.",
        None,
        None,
        "Checking",
    );
    check(
        &Access::Writable(revision.clone()),
        "Writable.",
        Some(Remedy::TurnReadOnlyOn),
        Some("Turn read-only on"),
        "Writable",
    );
    check(
        &Access::ReadOnly(Some(revision.clone())),
        "Read-only for all contexts of this cluster.",
        Some(Remedy::TurnReadOnlyOff {
            seen: Some(revision.clone()),
        }),
        Some("Turn off read-only"),
        "Read-only",
    );
    check(
        &Access::ReadOnly(None),
        "Read-only for all contexts of this cluster.",
        Some(Remedy::TurnReadOnlyOff { seen: None }),
        Some("Turn off read-only"),
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::Unclear(REFUSED_TEXT)),
        "Read-only. Cannot verify which cluster this is. Ask your administrator for permission \
         to get the kube-system namespace.",
        Some(Remedy::Retry),
        Some("Retry"),
        "Read-only",
    );
    for text in [UNREAD_TEXT, OTHER_TEXT, NO_UID_TEXT, "some other reason"] {
        check(
            &Access::Restricted(Restriction::Unclear(text)),
            "Read-only. Cannot verify which cluster this is.",
            Some(Remedy::Retry),
            Some("Retry"),
            "Read-only",
        );
    }
    check(
        &Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT)),
        "Read-only. This connection cannot identify the cluster.",
        None,
        None,
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::Unclear(UNVERIFIED_TEXT)),
        "Read-only. TLS verification is turned off. Turn it on in your kubeconfig and restart \
         Kybernetra.",
        None,
        None,
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::Unclear(NO_TLS_TEXT)),
        "Read-only. The server is reached without TLS. Use an https server in your kubeconfig \
         and restart Kybernetra.",
        None,
        None,
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::Settings(
            "the saved cluster settings could not be read",
        )),
        "Read-only. The saved cluster settings could not be read.",
        Some(Remedy::Retry),
        Some("Retry"),
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::Moved(ClusterId::new("uid-a"))),
        "Read-only. This context now reaches another cluster than before.",
        Some(Remedy::ConfirmCluster {
            from: ClusterId::new("uid-a"),
        }),
        Some("Confirm the new cluster"),
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::NewEndpoint),
        "Read-only. This cluster is reached through a new address or certificate.",
        Some(Remedy::ConfirmEndpoint),
        Some("Confirm the new endpoint"),
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::Unsaved),
        "Read-only in this window. Until that is saved, other windows and the next start do \
         not know.",
        Some(Remedy::SaveReadOnly),
        Some("Save read-only"),
        "Read-only",
    );
    check(
        &Access::Restricted(Restriction::Build),
        "This build of Kybernetra is read-only.",
        None,
        None,
        "Read-only build",
    );
}

#[test]
fn the_end_of_a_terminal_names_its_cause() {
    let ending = " This terminal ended; what ran may still be running.";
    assert_eq!(
        ended(&Access::ReadOnly(Some(Revision::new("rev1")))),
        format!("Read-only was turned on.{ending}")
    );
    assert_eq!(
        ended(&Access::Restricted(Restriction::Unsaved)),
        format!("Read-only was turned on.{ending}")
    );
    assert_eq!(
        ended(&Access::Writable(Revision::new("rev1"))),
        format!("This cluster's read-only setting changed.{ending}")
    );
    let damaged = Access::Restricted(Restriction::Settings(DAMAGED_TEXT));
    assert_eq!(
        ended(&damaged),
        format!("{}{ending}", describe(&damaged).text)
    );
    assert_eq!(
        describe(&Access::Restricted(Restriction::Unsaved)).remedy,
        Some(Remedy::SaveReadOnly)
    );
}

#[test]
fn sentence_capitalizes_and_ends_with_a_period() {
    assert_eq!(
        sentence("the saved cluster settings are damaged"),
        "The saved cluster settings are damaged."
    );
    assert_eq!(
        sentence(UNSURE_TEXT),
        "The cluster settings were changed, but the change may not outlast a power failure."
    );
    assert_eq!(sentence(""), "");
    assert_eq!(sentence("already done."), "Already done.");
}

/// The feature must reach the core crate through both manifests.
#[test]
fn only_the_read_only_build_restricts_every_store() {
    let access = Store::temp().access(None, &known("uid-a", "sha256:one"));
    let restricted = access == Access::Restricted(Restriction::Build);
    assert_eq!(restricted, cfg!(feature = "read-only"));
}

#[test]
fn a_production_remedy_names_the_mark() {
    assert_eq!(Remedy::SetProduction(true).label(), "Mark as production");
    assert_eq!(
        Remedy::SetProduction(false).label(),
        "Remove production mark"
    );
}
