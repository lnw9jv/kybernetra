mod support;

use std::sync::{Arc, Mutex};

use http_body_util::BodyExt as _;
use kube::Client;
use kybernetra::catalog::Resource;
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Review};
use kybernetra::session::Failure;
use kybernetra::topology::{ObjectRef, TopologyError};
use kybernetra_cluster::Backend;
use kybernetra_cluster::kube::KubeBackend;
use serde_json::{Value, json};
use support::{client_and_handle, json_response, status};
use tokio::runtime::Handle;

fn object(kind: &str, plural: &str) -> ObjectRef {
    ObjectRef {
        resource: Resource {
            group: String::new(),
            version: "v1".into(),
            kind: kind.into(),
            singular: kind.to_lowercase(),
            plural: plural.into(),
            short_names: vec![],
            namespaced: true,
        },
        namespace: "ns".into(),
        name: "one".into(),
        uid: "u1".into(),
    }
}

fn live(version: &str, data: Value) -> Value {
    json!({"apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": "one", "namespace": "ns", "uid": "u1", "resourceVersion": version,
            "managedFields": [{"manager": "kubectl", "operation": "Update"}]},
        "data": data, "status": {"seen": version}})
}

struct Put {
    uri: String,
    body: Value,
}

/// An answer that never comes: the connection breaks.
const LOST: u16 = 0;
/// An answer that takes longer than anyone waits.
const SILENT: u16 = 1;

/// Reads `gets` in turn, the last one again and again, and answers each PUT
/// with the next of `puts`, or by echoing its body.
fn serve(gets: Vec<Value>, puts: Vec<(u16, Value)>) -> (Client, Arc<Mutex<Vec<Put>>>) {
    let (client, mut handle) = client_and_handle();
    let sent: Arc<Mutex<Vec<Put>>> = Arc::default();
    let record = sent.clone();
    tokio::spawn(async move {
        let (mut reads, mut puts) = (0, puts.into_iter());
        let mut unanswered = vec![];
        while let Some((request, send)) = handle.next_request().await {
            if request.method() == "GET" {
                send.send_response(json_response(200, &gets[reads.min(gets.len() - 1)]));
                reads += 1;
                continue;
            }
            assert_eq!(request.method(), "PUT");
            let uri = request.uri().to_string();
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let (code, answer) = puts.next().unwrap_or((200, body.clone()));
            record.lock().unwrap().push(Put { uri, body });
            match code {
                LOST => drop(send),
                SILENT => unanswered.push(send),
                code => send.send_response(json_response(code, &answer)),
            }
        }
    });
    (client, sent)
}

/// A dry run of `draft`.
async fn run(
    object: ObjectRef,
    gets: Vec<Value>,
    puts: Vec<(u16, Value)>,
    draft: impl Fn(&str) -> String,
) -> (Result<Review, DraftError>, Vec<Put>) {
    let (client, sent) = serve(gets, puts);
    let (store, cluster, endpoint, _) = support::writable();
    let backend =
        KubeBackend::with_identity(client, Handle::current(), cluster, endpoint, store, None);
    let base = backend.manifest(object.clone()).await.unwrap();
    let text = draft(&base.text);
    let result = backend.dry_run(object, base, text).await;
    let sent = std::mem::take(&mut *sent.lock().unwrap());
    assert!(sent.iter().all(|put| put.uri.contains("dryRun=All")));
    (result.map(|reviewed| reviewed.review), sent)
}

/// `draft` applied.
async fn run_apply(
    object: ObjectRef,
    gets: Vec<Value>,
    puts: Vec<(u16, Value)>,
    draft: impl Fn(&str) -> String,
) -> (Result<Manifest, ApplyError>, Vec<Put>) {
    let (client, sent) = serve(gets, puts);
    let (store, cluster, endpoint, revision) = support::writable();
    let backend =
        KubeBackend::with_identity(client, Handle::current(), cluster, endpoint, store, None);
    let base = backend.manifest(object.clone()).await.unwrap();
    let text = draft(&base.text);
    let result = backend.apply(object, base, text, revision).await;
    let sent = std::mem::take(&mut *sent.lock().unwrap());
    (result, sent)
}

fn config_map() -> ObjectRef {
    object("ConfigMap", "configmaps")
}

fn to_two(text: &str) -> String {
    text.replace("a: one", "a: two")
}

#[tokio::test]
async fn a_dry_run_sends_the_whole_object_and_returns_what_would_be_stored() {
    let (result, puts) = run(
        config_map(),
        vec![live("7", json!({"a": "one", "b": "yes"}))],
        vec![],
        to_two,
    )
    .await;
    assert!(result.unwrap().after.text.contains("a: two"));
    assert_eq!(puts.len(), 1);
    assert!(
        puts[0]
            .uri
            .starts_with("/api/v1/namespaces/ns/configmaps/one?")
    );
    for part in [
        "dryRun=All",
        "fieldValidation=Strict",
        "fieldManager=kybernetra",
    ] {
        assert!(puts[0].uri.contains(part), "{}", puts[0].uri);
    }
    // Everything the text leaves out goes back as it was.
    assert_eq!(puts[0].body, live("7", json!({"a": "two", "b": "yes"})));
}

#[tokio::test]
async fn a_bad_draft_is_refused_without_a_request() {
    for (from, to, line) in [
        ("a: one", "a: one: two", Some(3)),
        ("a: one", "a: [", None),
        ("a: one", "a: !!float 0x", Some(3)),
        ("a: one", "a: !!float 0o89", Some(3)),
        ("a: one", "a: !!float 0b102", Some(3)),
        ("a: one", "a: one\n  a: two", Some(4)),
        ("kind: ConfigMap", "kind: Secret", None),
        ("name: one", "name: other", None),
        ("namespace: ns", "namespace: other", None),
        ("name: one", "name: one\n  uid: u2", None),
        ("name: one", "name: one\n  uid: null", None),
        ("name: one", "name: one\n  resourceVersion:", None),
        ("kind: ConfigMap", "kind: ConfigMap\nstatus: null", None),
        ("kind: ConfigMap", "kind: ConfigMap\nstatus: {}", None),
        ("namespace: ns\n", "namespace: ns\n---\na: b\n", Some(9)),
    ] {
        let one = json!({"a": "one"});
        let draft = |text: &str| {
            assert!(text.contains(from), "{text}");
            text.replace(from, to)
        };
        let (result, puts) = run(config_map(), vec![live("7", one)], vec![], draft).await;
        let Err(DraftError::Invalid { line: found, .. }) = result else {
            panic!("{to:?}: {result:?}");
        };
        if line.is_some() {
            assert_eq!(found, line, "{to:?}");
        }
        assert!(puts.is_empty(), "{to:?}");
    }
    for text in ["", "- a", "just text"] {
        let one = vec![live("7", json!({}))];
        let (result, puts) = run(config_map(), one, vec![], |_| text.into()).await;
        assert!(
            matches!(result, Err(DraftError::Invalid { .. })),
            "{text:?}"
        );
        assert!(puts.is_empty());
    }
}

/// `012` is octal to kubectl, and a file mode is the usual place for it.
#[tokio::test]
async fn numbers_and_booleans_read_as_kubectl_reads_them() {
    let (_, puts) = run(
        config_map(),
        vec![live("7", json!({"a": "one"}))],
        vec![],
        |text| text.replace("a: one", "a: 0644\n  b: yes\n  c: \"0644\"\n  d: 1.0"),
    )
    .await;
    assert_eq!(
        puts[0].body["data"].to_string(),
        r#"{"a":420,"b":true,"c":"0644","d":1.0}"#
    );
}

#[tokio::test]
async fn editing_another_field_keeps_numeric_looking_strings() {
    let data = |a: &str| {
        json!({
            "a": a, "b": "09", "c": "-08", "d": "0o89", "e": "0O8",
            "f": "0xFFFFFFFFFFFFFFFFFFFF", "g": "-0XFFFF_FFFF_FFFF_FFFF_FFFF_",
            "h": "0b10000000000000000000000000000000000000000000000000000000000000000", "i": "0x", "j": "0b12",
        })
    };
    let (result, puts) = run(config_map(), vec![live("7", data("one"))], vec![], to_two).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(puts[0].body["data"], data("two"));
}

#[tokio::test]
async fn numeric_looking_keys_stay_strings_in_nested_mappings() {
    let (result, puts) = run(
        config_map(),
        vec![live("7", json!({"a": "one"}))],
        vec![],
        |text| {
            text.replace(
                "a: one",
                "09: one\n  list: [{08: two}, {09: !!float '09'}]\n  08: !!float 08",
            )
        },
    )
    .await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        puts[0].body["data"],
        json!({"09":"one","list":[{"08":"two"},{"09":9.0}],"08":8.0})
    );
}

#[tokio::test]
async fn a_key_used_as_a_value_is_checked_at_the_alias() {
    for key in [
        "09",
        "07777777777777777777777777777777777777777777777777",
        "0x10000000000000000",
    ] {
        let (result, puts) = run(
            config_map(),
            vec![live("7", json!({"a":"one"}))],
            vec![],
            |text| text.replace("a: one", &format!("&n {key}: name\n  b: [*n]")),
        )
        .await;
        assert!(
            matches!(result, Err(DraftError::Invalid { line: Some(4), .. })),
            "{result:?}"
        );
        assert!(puts.is_empty());
    }
    let (result, puts) = run(
        config_map(),
        vec![live("7", json!({"a":"one"}))],
        vec![],
        |text| text.replace("a: one", "&n '09': name\n  b: *n\n  &unused 08: other"),
    )
    .await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        puts[0].body["data"],
        json!({"09":"name","b":"09","08":"other"})
    );
}

#[tokio::test]
async fn tagged_block_floats_preserve_the_surrounding_mapping() {
    for style in ["|-", ">-", "|", ">"] {
        let (result, puts) = run(
            config_map(),
            vec![live("7", json!({"a":"one"}))],
            vec![],
            |text| {
                text.replace(
                    "a: one",
                    &format!(
                        "a: !!float {style} # 09\n    09\n  b: !!float {style}\n    -08\n  c: ok"
                    ),
                )
            },
        )
        .await;
        assert!(result.is_ok(), "{style}: {result:?}");
        assert_eq!(puts[0].body["data"], json!({"a":9.0,"b":-8.0,"c":"ok"}));
    }
}

#[tokio::test]
async fn whitespace_around_tagged_floats_does_not_change_their_type() {
    for value in [
        "' 09 '",
        r#"" 09 ""#,
        "|-\n    09  ",
        ">-\n\n    09",
        "|+\r\n\r\n    09  ",
    ] {
        let (result, puts) = run(
            config_map(),
            vec![live("7", json!({"a":"one"}))],
            vec![],
            |text| {
                text.replace(
                    "a: one",
                    &format!("a: !!float {value}\n  b: ' 09 '\n  c: !!float ' -08 '"),
                )
            },
        )
        .await;
        assert!(result.is_ok(), "{value:?}: {result:?}");
        assert_eq!(puts[0].body["data"], json!({"a":9.0,"b":" 09 ","c":-8.0}));
    }
}

/// Beyond 64 bits a number would be sent as the nearest float.
#[tokio::test]
async fn a_whole_number_that_would_lose_digits_is_refused_here() {
    let send = |value: &'static str| {
        let gets = vec![live("7", json!({"a": "one"}))];
        run(config_map(), gets, vec![], move |text| {
            // After text whose bytes and characters differ in number.
            text.replace("a: one", &format!("ก: กข\n  a: [x, {value}]"))
        })
    };
    for value in [
        "18446744073709551616",
        "-9223372036854775809",
        "+18446744073709551617",
        "02000000000000000000000",
        "0o2000000000000000000000",
        "-0O1000000000000000000001",
        "-01000000000000000000001",
        "077777777777777777777777777777777777777777777777777777777",
        "0x10000000000000000",
        "0XFFFFFFFFFFFFFFFFFFFF",
        "+0xFFFF_FFFF_FFFF_FFFF_FFFF",
        "-0x8000000000000001",
        "0b10000000000000000000000000000000000000000000000000000000000000000",
        "-0B1000000000000000000000000000000000000000000000000000000000000001",
        "!!float 0x2000000000000e1",
        "!!float '-0X2000000000000E1'",
        "!!float 0x20000000000000",
        "!!float 0o400000000000000001",
        "!!float 0xFFFFFFFFFFFFFFFFFFFF",
        "!!float 09007199254740993",
        "!!float '09007199254740993'",
        "!!float ' 09007199254740993 '",
    ] {
        let (result, puts) = send(value).await;
        let Err(DraftError::Invalid { line, reason }) = result else {
            panic!("{value}: {result:?}");
        };
        assert_eq!(line, Some(4), "{value}");
        assert!(
            reason.contains("too large") || reason == "JSON number out of range",
            "{reason}"
        );
        assert!(puts.is_empty(), "{value}");
    }
    for value in [
        "09",
        "-08",
        "+009",
        "09007199254740991",
        "09007199254740993",
    ] {
        let (result, puts) = send(value).await;
        let Err(DraftError::Invalid { line, reason }) = result else {
            panic!("{value}: {result:?}");
        };
        assert_eq!(line, Some(4), "{value}");
        assert!(reason.contains("leading zero"), "{reason}");
        assert!(puts.is_empty(), "{value}");
    }
    for (value, sent) in [
        ("!!str 09", json!("09")),
        ("0o644", json!(420)),
        (
            "[!!float 09, !!str 09, !!float -08]",
            json!([9.0, "09", -8.0]),
        ),
        (
            "!!str 077777777777777777777777777777777777777777777777777777777",
            json!("077777777777777777777777777777777777777777777777777777777"),
        ),
        ("!!float 09", json!(9.0)),
        ("!!float '09'", json!(9.0)),
        (r#"!!float "-08""#, json!(-8.0)),
        (
            r#"[!!float '09', "09", !!float "+08"]"#,
            json!([9.0, "09", 8.0]),
        ),
        ("0o89", json!("0o89")),
        ("!!float -08", json!(-8.0)),
        ("!!float 0644", json!(644.0)),
        ("!!float 0o644", json!(420.0)),
        ("!!float 0x10", json!(16.0)),
        ("!!float '-0XeF'", json!(-239.0)),
        ("!!float +0b101", json!(5.0)),
        ("!!float 0x1fffffffffffff", json!(9007199254740991.0)),
        ("!!str 0x10", json!("0x10")),
        ("0x2000000000000e1", json!(144115188075856097_u64)),
        ("0xFFFFFFFFFFFFFFFF", json!(u64::MAX)),
        ("-0x8000000000000000", json!(i64::MIN)),
        (
            "0b1111111111111111111111111111111111111111111111111111111111111111",
            json!(u64::MAX),
        ),
        ("0xZZ", json!("0xZZ")),
        ("0b12", json!("0b12")),
        ("'0x10000000000000000'", json!("0x10000000000000000")),
        ("!!str 0x10000000000000000", json!("0x10000000000000000")),
        ("01777777777777777777777", json!(u64::MAX)),
        ("-01000000000000000000000", json!(i64::MIN)),
        ("9", json!(9)),
        ("\"09\"", json!("09")),
        ("'08'", json!("08")),
        ("09.5", json!(9.5)),
        ("18446744073709551615", json!(u64::MAX)),
        ("-9223372036854775808", json!(i64::MIN)),
        ("\"18446744073709551616\"", json!("18446744073709551616")),
        ("9007199254740993", json!(9007199254740993_u64)),
        // Written as a float, by the user or by this app.
        ("1e21", json!(1e21)),
        ("1.8446744073709552e+19", json!(18446744073709551616.0)),
    ] {
        let (result, puts) = send(value).await;
        assert!(result.is_ok(), "{value}: {result:?}");
        assert_eq!(puts[0].body["data"]["a"][1], sent, "{value}");
    }
}

/// An edit sends the whole object, so what the user left alone must be read
/// exactly: a digit lost here would not even show in the review.
#[tokio::test]
async fn long_decimals_go_back_as_they_came() {
    let data = |a: &str| json!({"a": a, "b": 0.49406962254148357, "c": -2.3624865652539077e-47});
    let (result, puts) = run(config_map(), vec![live("7", data("one"))], vec![], to_two).await;
    assert!(
        result
            .unwrap()
            .after
            .text
            .contains("b: 0.49406962254148357")
    );
    assert_eq!(puts[0].body["data"], data("two"));
}

/// The parser allows 64 levels. All must fit the stack of the thread that asks.
#[tokio::test]
async fn a_deeply_nested_draft_is_read() {
    let nested = |levels: usize| format!("a: {}one{}", "[".repeat(levels), "]".repeat(levels));
    for (levels, fits) in [(60, true), (200, false)] {
        let gets = vec![live("7", json!({"a": "one"}))];
        let draft = |text: &str| text.replace("a: one", &nested(levels));
        let (result, puts) = run(config_map(), gets, vec![], draft).await;
        assert_eq!(puts.len(), usize::from(fits), "{levels}: {result:?}");
    }
}

fn conflict() -> (u16, Value) {
    (409, status("", 409, "Conflict", "SENTINEL").body)
}

#[tokio::test]
async fn a_conflict_over_the_status_alone_is_sent_again() {
    let one = || json!({"a": "one"});
    let gets = vec![live("1", one()), live("2", one()), live("3", one())];
    let (result, puts) = run(config_map(), gets, vec![conflict()], to_two).await;
    assert!(result.unwrap().after.text.contains("a: two"));
    let versions: Vec<_> = puts
        .iter()
        .map(|put| put.body["metadata"]["resourceVersion"].clone())
        .collect();
    assert_eq!(versions, ["2", "3"]);
}

#[tokio::test]
async fn an_object_that_never_rests_is_given_up_on() {
    let gets = (1..10)
        .map(|version| live(&version.to_string(), json!({"a": "one"})))
        .collect();
    let puts = (0..10).map(|_| conflict()).collect();
    let (result, puts) = run(config_map(), gets, puts, to_two).await;
    assert!(matches!(
        result,
        Err(DraftError::Read(TopologyError::Failure(_)))
    ));
    assert_eq!(puts.len(), 4);
}

/// The last conflict is looked into like the others, but not followed by a write.
#[tokio::test]
async fn the_last_conflict_is_explained_too() {
    let one = |version: &str| live(version, json!({"a": "one"}));
    let theirs = live("6", json!({"a": "theirs"}));
    for (last, changed) in [(theirs, true), (one("5"), false)] {
        // The first is the base, the next four are sent against.
        let gets = || {
            vec![
                one("1"),
                one("2"),
                one("3"),
                one("4"),
                one("5"),
                last.clone(),
            ]
        };
        let puts = || (0..10).map(|_| conflict()).collect();
        let check = |error: DraftError, sent: usize| {
            assert_eq!(sent, 4);
            match error {
                DraftError::Changed(now) => assert!(changed && now.text.contains("a: theirs")),
                error => assert_eq!(
                    (error, changed),
                    (DraftError::Rejected("SENTINEL".into()), false)
                ),
            }
        };
        let (result, sent) = run(config_map(), gets(), puts(), to_two).await;
        check(result.unwrap_err(), sent.len());
        let (result, sent) = run_apply(config_map(), gets(), puts(), to_two).await;
        let Err(ApplyError::Draft(error)) = result else {
            panic!("{result:?}");
        };
        check(error, sent.len());
    }
}

/// Then it was not refused for its version, and the same would be refused again.
#[tokio::test]
async fn a_conflict_with_the_version_unmoved_is_a_refusal() {
    let gets = || vec![live("7", json!({"a": "one"}))];
    let expected = DraftError::Rejected("SENTINEL".into());
    let (result, puts) = run(config_map(), gets(), vec![conflict()], to_two).await;
    assert_eq!((result, puts.len()), (Err(expected.clone()), 1));
    let (result, puts) = run_apply(config_map(), gets(), vec![conflict()], to_two).await;
    assert_eq!((result, puts.len()), (Err(ApplyError::Draft(expected)), 1));

    // Refused for its version first, then for something else.
    let moved = vec![
        live("1", json!({"a": "one"})),
        live("2", json!({"a": "one"})),
        live("3", json!({"a": "one"})),
    ];
    let twice = vec![conflict(), conflict()];
    let (result, puts) = run_apply(config_map(), moved, twice, to_two).await;
    assert!(
        matches!(result, Err(ApplyError::Draft(DraftError::Rejected(_)))),
        "{result:?}"
    );
    assert_eq!(puts.len(), 2);

    // A Secret's refusal is not quoted.
    let edit = |text: &str| text.replace("Mg==", "Mw==");
    let secret_ref = object("Secret", "secrets");
    let (result, puts) = run_apply(secret_ref, vec![secret()], vec![conflict()], edit).await;
    let hidden = DraftError::Rejected("HTTP 409".into());
    assert_eq!((result, puts.len()), (Err(ApplyError::Draft(hidden)), 1));
}

#[tokio::test]
async fn a_competing_edit_is_returned_and_nothing_is_sent_over_it() {
    let theirs = live("2", json!({"a": "one", "b": "theirs"}));
    let gets = vec![live("1", json!({"a": "one"})), theirs];
    let (result, puts) = run(config_map(), gets, vec![], to_two).await;
    let Err(DraftError::Changed(now)) = result else {
        panic!("{result:?}");
    };
    assert!(now.text.contains("b: theirs"));
    assert!(puts.is_empty());
}

#[tokio::test]
async fn another_object_under_the_name_is_refused() {
    let mut other = live("2", json!({"a": "one"}));
    other["metadata"]["uid"] = json!("u2");
    let gets = vec![live("1", json!({"a": "one"})), other];
    let (result, puts) = run(config_map(), gets, vec![], to_two).await;
    assert_eq!(result, Err(DraftError::Read(TopologyError::Replaced)));
    assert!(puts.is_empty());
}

#[tokio::test]
async fn a_refusal_carries_the_servers_reason_cleaned_and_bounded() {
    let message = format!("spec.x: bad\u{1b}[31m value {}", "x".repeat(5000));
    for code in [400, 403, 422, 500] {
        let refusal = (code, status("", code, "Invalid", &message).body);
        let gets = vec![live("1", json!({"a": "one"}))];
        let (result, _) = run(config_map(), gets, vec![refusal], to_two).await;
        let Err(DraftError::Rejected(text)) = result else {
            panic!("{code}: {result:?}");
        };
        assert!(text.contains("spec.x: bad value"), "{text}");
        assert!(text.len() < 2200, "{}", text.len());
    }
    let refusal = (401, status("", 401, "Unauthorized", "SENTINEL").body);
    let gets = vec![live("1", json!({"a": "one"}))];
    let (result, _) = run(config_map(), gets, vec![refusal], to_two).await;
    assert!(matches!(
        result,
        Err(DraftError::Read(TopologyError::Failure(
            Failure::Unauthorized(_)
        )))
    ));
}

fn secret() -> Value {
    json!({"apiVersion": "v1", "kind": "Secret", "data": {"a": "aHVudGVyMg=="},
        "metadata": {"name": "one", "namespace": "ns", "uid": "u1", "resourceVersion": "1"}})
}

#[tokio::test]
async fn a_refused_secret_names_the_field_and_never_the_value() {
    let mut body = status(
        "",
        422,
        "Invalid",
        "data[a]: Invalid value: \"aHVudGVyMg==\"",
    )
    .body;
    body["details"] = json!({"causes": [{"field": "data[a]", "reason": "FieldValueInvalid",
        "message": "Invalid value: \"aHVudGVyMg==\""}]});
    let secret_ref = || object("Secret", "secrets");
    let edit = |text: &str| text.replace("aHVudGVyMg==", "aHVudGVyMw==");
    let (result, _) = run(secret_ref(), vec![secret()], vec![(422, body)], edit).await;
    let text = format!("{result:?}");
    assert!(
        text.contains("data[a]") && text.contains("FieldValueInvalid"),
        "{text}"
    );
    assert!(!text.contains("aHVu"), "{text}");
    // Nor does a mistake in the draft quote it.
    let broken = |text: &str| text.replace("aHVudGVyMg==", "*aHVudGVyMg");
    let (result, _) = run(secret_ref(), vec![secret()], vec![], broken).await;
    let text = format!("{result:?}");
    assert!(text.contains("Invalid") && !text.contains("aHVu"), "{text}");
}

/// A webhook may put a value where a field, a reason or a code's name belongs.
#[tokio::test]
async fn a_refused_secret_shows_only_known_fields_and_reasons() {
    let cause = |field: &str, reason: &str| json!({"field": field, "reason": reason});
    for (code, reason, causes, expected) in [
        (
            422,
            "Invalid",
            vec![cause("hunter", "FieldValueInvalid")],
            "HTTP 422",
        ),
        (422, "Invalid", vec![cause("data[hunter]", "")], "HTTP 422"),
        (
            422,
            "Invalid",
            vec![cause("data[a]", "hunter")],
            "data[a]: refused",
        ),
        (
            422,
            "Invalid",
            vec![
                cause("hunter", "hunter"),
                cause("type", "FieldValueInvalid"),
            ],
            "type: FieldValueInvalid",
        ),
        // A key the draft adds, and one it removes.
        (
            422,
            "Invalid",
            vec![cause("data[b]", "FieldValueTooLong")],
            "data[b]: FieldValueTooLong",
        ),
        (
            422,
            "Invalid",
            vec![cause("data[a]", "FieldValueRequired")],
            "data[a]: FieldValueRequired",
        ),
        (501, "hunter", vec![], "HTTP 501"),
    ] {
        let mut body = status("", code, reason, "hunter").body;
        body["details"] = json!({"causes": causes});
        let edit = |text: &str| text.replace("a: aHVudGVyMg==", "b: aHVudGVyMw==");
        let secret_ref = object("Secret", "secrets");
        let (result, _) = run(secret_ref, vec![secret()], vec![(code, body)], edit).await;
        let text = format!("{result:?}");
        assert!(
            text.contains(&format!("\"{expected}\"")),
            "{expected}: {text}"
        );
        assert!(!text.contains("hunter"), "{text}");
    }
}

#[tokio::test]
async fn whoever_may_undo_the_edit_is_named() {
    let mut owned = live("1", json!({"a": "one"}));
    owned["metadata"]["ownerReferences"] = json!([
        {"apiVersion": "apps/v1", "kind": "Deployment", "name": "web", "uid": "d", "controller": true},
        {"apiVersion": "v1", "kind": "Node", "name": "n", "uid": "n"}]);
    owned["metadata"]["managedFields"] = json!([
        {"manager": "helm", "operation": "Update"}, {"manager": "helm", "operation": "Apply"},
        {"manager": "kubectl-edit", "operation": "Update"},
        {"manager": "kube-controller-manager", "operation": "Update"},
        {"manager": "kubelet", "operation": "Update"},
        {"manager": "kube-team-operator", "operation": "Apply"},
        {"manager": "operator", "operation": "Update", "subresource": "status"}]);
    let (result, _) = run(config_map(), vec![owned], vec![], to_two).await;
    assert_eq!(
        result.unwrap().notes,
        [
            "Deployment web controls this object and may undo the edit.",
            "Also managed by helm, kube-team-operator, which may undo the edit."
        ]
    );
}

#[tokio::test]
async fn a_large_draft_is_read_whole() {
    let big: serde_json::Map<String, Value> = (0..20_000)
        .map(|i| {
            (
                format!("k{i}"),
                json!(format!("some value number {i} of many")),
            )
        })
        .chain([("a".to_string(), json!("one"))])
        .collect();
    let gets = vec![live("1", Value::Object(big))];
    let (result, puts) = run(config_map(), gets, vec![], to_two).await;
    assert!(result.unwrap().after.text.contains("  a: two\n"));
    assert_eq!(puts[0].body["data"].as_object().unwrap().len(), 20_001);
}

#[tokio::test]
async fn a_mistake_is_told_in_the_users_words() {
    let one = vec![live("7", json!({"a": "one"}))];
    let twice = |text: &str| text.replace("a: one", "a: one\n  a: two");
    let (result, _) = run(config_map(), one, vec![], twice).await;
    assert_eq!(
        result,
        Err(DraftError::Invalid {
            line: Some(4),
            reason: "duplicate mapping key: a".into()
        })
    );
}

/// The server's words are held back for a Secret, but not that it is about access.
#[tokio::test]
async fn a_secret_that_may_not_be_changed_says_so() {
    let mut denied = status("", 403, "Forbidden", "SENTINEL").body;
    // As an admission policy answers: a cause that names no field.
    denied["details"] = json!({"causes": [{"message": "SENTINEL"}]});
    let denied = (403, denied);
    let edit = |text: &str| text.replace("Mg==", "Mw==");
    let secret_ref = object("Secret", "secrets");
    let (result, _) = run(secret_ref, vec![secret()], vec![denied], edit).await;
    assert_eq!(
        result,
        Err(DraftError::Rejected(
            "not allowed to update secrets in ns, or a policy forbids this change".into()
        ))
    );
}

#[tokio::test]
async fn a_secret_value_that_is_not_base64_is_refused_here() {
    let set = |value: &'static str| {
        move |text: &str| text.replace("a: aHVudGVyMg==", &format!("a: {value}"))
    };
    for value in ["hunter2-plain", "aHVudGVyMg", "12"] {
        let (result, puts) = run(
            object("Secret", "secrets"),
            vec![secret()],
            vec![],
            set(value),
        )
        .await;
        assert_eq!(
            result,
            Err(DraftError::Invalid {
                line: None,
                reason: "data.a is not base64".into()
            }),
            "{value}"
        );
        assert!(puts.is_empty());
    }
    // Kubernetes reads past line breaks, and takes no value at all.
    for value in ["\"\"", "null", "|\n    aHVu\n    dGVyMg=="] {
        let (result, _) = run(
            object("Secret", "secrets"),
            vec![secret()],
            vec![],
            set(value),
        )
        .await;
        assert!(result.is_ok(), "{value}: {result:?}");
    }
}

#[tokio::test]
async fn an_apply_writes_once_and_returns_what_was_stored() {
    let gets = vec![live("7", json!({"a": "one", "b": "yes"}))];
    let mut stored = live("8", json!({"a": "two", "b": "yes"}));
    stored["metadata"]["labels"] = json!({"by": "webhook"});
    let (result, puts) = run_apply(config_map(), gets, vec![(200, stored)], to_two).await;
    let now = result.unwrap();
    assert!(now.text.contains("a: two") && now.text.contains("by: webhook"));
    assert_eq!(puts.len(), 1);
    assert!(!puts[0].uri.contains("dryRun"), "{}", puts[0].uri);
    for part in ["fieldValidation=Strict", "fieldManager=kybernetra"] {
        assert!(puts[0].uri.contains(part), "{}", puts[0].uri);
    }
    // The version and UID that were read: the server refuses any other.
    assert_eq!(puts[0].body, live("7", json!({"a": "two", "b": "yes"})));
}

#[tokio::test]
async fn an_apply_goes_on_only_when_the_status_alone_moved() {
    let one = || json!({"a": "one"});
    let gets = vec![live("1", one()), live("2", one()), live("3", one())];
    let (result, puts) = run_apply(config_map(), gets, vec![conflict()], to_two).await;
    assert!(result.unwrap().text.contains("a: two"));
    let versions: Vec<_> = puts
        .iter()
        .map(|put| put.body["metadata"]["resourceVersion"].clone())
        .collect();
    assert_eq!(versions, ["2", "3"]);

    let theirs = || live("3", json!({"a": "theirs"}));
    // Changed between the review and the apply, and between its read and write.
    for (gets, sent) in [
        (vec![live("1", one()), theirs()], 0),
        (vec![live("1", one()), live("2", one()), theirs()], 1),
    ] {
        let (result, puts) = run_apply(config_map(), gets, vec![conflict()], to_two).await;
        let Err(ApplyError::Draft(DraftError::Changed(now))) = result else {
            panic!("{result:?}");
        };
        assert!(now.text.contains("a: theirs"));
        assert_eq!(puts.len(), sent);
    }
}

#[tokio::test]
async fn a_refused_apply_is_not_sent_again() {
    for code in [400, 401, 403, 404, 405, 422, 429] {
        let refusal = (code, status("", code, "Refused", "no").body);
        let gets = vec![live("1", json!({"a": "one"}))];
        let (result, puts) = run_apply(config_map(), gets, vec![refusal], to_two).await;
        assert!(
            matches!(result, Err(ApplyError::Draft(_))),
            "{code}: {result:?}"
        );
        assert_eq!(puts.len(), 1, "{code}");
    }
    let gets = vec![live("1", json!({"a": "one"}))];
    let broken = |text: &str| text.replace("a: one", "a: [");
    let (result, puts) = run_apply(config_map(), gets, vec![], broken).await;
    assert!(matches!(
        result,
        Err(ApplyError::Draft(DraftError::Invalid { .. }))
    ));
    assert!(puts.is_empty());
}

/// None of these answers says whether the change was stored. It is never sent
/// again; the object is read instead.
#[tokio::test(start_paused = true)]
async fn an_apply_without_a_clear_answer_reads_the_object_again() {
    let one = || json!({"a": "one"});
    let gone = json!("not an object");
    for (code, body) in [
        (LOST, Value::Null),
        (SILENT, Value::Null),
        (200, gone),
        (408, status("", 408, "Timeout", "m").body),
        (500, status("", 500, "InternalError", "m").body),
        (503, status("", 503, "ServiceUnavailable", "m").body),
        (504, status("", 504, "Timeout", "m").body),
    ] {
        for stored in ["one", "two"] {
            let after = live("3", json!({"a": stored}));
            let gets = vec![live("1", one()), live("2", one()), after];
            let answer = vec![(code, body.clone())];
            let (result, puts) = run_apply(config_map(), gets, answer, to_two).await;
            let Err(ApplyError::Lost { now: Some(now), .. }) = result else {
                panic!("{code}: {result:?}");
            };
            assert!(now.text.contains(&format!("a: {stored}")), "{code}");
            assert_eq!(puts.len(), 1, "{code}");
        }
    }
}

#[tokio::test]
async fn a_lost_apply_of_a_secret_quotes_nothing() {
    let answer = (
        500,
        status("", 500, "aHVu", "aHVudGVyMg== aHVudGVyMw==").body,
    );
    let edit = |text: &str| text.replace("Mg==", "Mw==");
    let secret_ref = object("Secret", "secrets");
    let (result, _) = run_apply(secret_ref, vec![secret()], vec![answer], edit).await;
    let text = format!("{result:?}");
    assert!(text.contains("Lost") && !text.contains("aHVu"), "{text}");
}

#[tokio::test]
async fn a_cluster_scoped_object_is_applied_without_a_namespace() {
    let mut scope = object("Namespace", "namespaces");
    scope.resource.namespaced = false;
    scope.namespace = String::new();
    let mut found = live("1", json!({"a": "one"}));
    found["kind"] = json!("Namespace");
    found["metadata"]
        .as_object_mut()
        .unwrap()
        .remove("namespace");
    let (result, puts) = run_apply(scope, vec![found], vec![], to_two).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(puts[0].uri.starts_with("/api/v1/namespaces/one?"));
}

/// Without a version the server could not refuse to write over a newer object.
#[tokio::test]
async fn an_object_without_a_version_is_not_written() {
    for version in [None, Some(json!("")), Some(Value::Null)] {
        let mut found = live("7", json!({"a": "one"}));
        let metadata = found["metadata"].as_object_mut().unwrap();
        match &version {
            Some(version) => metadata.insert("resourceVersion".into(), version.clone()),
            None => metadata.remove("resourceVersion"),
        };
        let (result, puts) = run(config_map(), vec![found.clone()], vec![], to_two).await;
        assert!(
            matches!(result, Err(DraftError::Read(_))),
            "{version:?}: {result:?}"
        );
        assert!(puts.is_empty(), "{version:?}");
        let (result, puts) = run_apply(config_map(), vec![found], vec![], to_two).await;
        assert!(
            matches!(result, Err(ApplyError::Draft(DraftError::Read(_)))),
            "{version:?}: {result:?}"
        );
        assert!(puts.is_empty(), "{version:?}");
    }
}

/// A proxy may answer 200 with anything. That is no review to approve, and no
/// proof that a change was stored.
#[tokio::test]
async fn an_answer_that_is_not_this_object_is_not_believed() {
    let one = || live("7", json!({"a": "one"}));
    let other = |field: &str, value: &str| {
        let mut object = live("8", json!({"a": "two"}));
        *object.pointer_mut(field).unwrap() = json!(value);
        object
    };
    for answer in [
        Value::Null,
        json!({}),
        json!({"metadata": {"uid": "u1"}}),
        other("/metadata/uid", "u2"),
        other("/metadata/name", "other"),
        other("/metadata/namespace", "other"),
        other("/kind", "Status"),
        other("/apiVersion", "v2"),
    ] {
        let puts = || vec![(200, answer.clone())];
        let (result, _) = run(config_map(), vec![one()], puts(), to_two).await;
        assert!(
            matches!(result, Err(DraftError::Read(_))),
            "{answer}: {result:?}"
        );
        let (result, sent) = run_apply(config_map(), vec![one()], puts(), to_two).await;
        assert!(
            matches!(result, Err(ApplyError::Lost { now: Some(_), .. })),
            "{answer}: {result:?}"
        );
        assert_eq!(sent.len(), 1, "{answer}");
    }
}
