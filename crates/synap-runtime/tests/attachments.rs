use serde_json::{json, Value};
use std::path::PathBuf;
use synap_core::{CanonicalValue, EntityId, KeyComponent, KeyScalar, TraitId};
use synap_runtime::{
    from_json, read_group_at, sys_backlinks_namespace, to_json, Engine, VersionedName, STDLIB,
};
use synap_store::{KeyWindow, MasterCustody, ProjChange, ScanDir, Volume, MAIN_ROOT};

const WORKSPACE: &[u8] = include_bytes!("../../synap-engine/src/workspace.lua");

struct Vault(PathBuf);

impl Vault {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("synap-attachments-{}.redb", EntityId::new())))
    }
    fn create(&self) -> Engine {
        let plugins = [STDLIB.as_bytes(), WORKSPACE];
        Engine::open_with_workers(
            Volume::create(&self.0, MasterCustody::Embedded)
                .unwrap()
                .volume,
            &plugins,
            1,
            1,
        )
        .unwrap()
    }
    fn reopen(&self) -> Engine {
        Engine::open_with_workers(Volume::open(&self.0, None).unwrap(), &[], 1, 1).unwrap()
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn name(text: &str) -> VersionedName {
    VersionedName::parse(text).expect("versioned name")
}
fn trait_id(text: &str) -> TraitId {
    TraitId::parse(text, 1).expect("trait id")
}
fn canon(value: Value) -> CanonicalValue {
    from_json(&value).expect("canonical args")
}
fn create(e: &mut Engine, schema: &str, v: Value) -> EntityId {
    e.create(&name(schema), &canon(v)).expect("create")
}
fn write(e: &mut Engine, id: EntityId, tr: &str, m: &str, v: Value) {
    e.write(id, &trait_id(tr), m, &canon(v)).expect("write");
}
fn write_draft(e: &mut Engine, d: &str, id: EntityId, tr: &str, m: &str, v: Value) {
    e.write_in_draft(d, id, &trait_id(tr), m, &canon(v))
        .expect("draft write");
}
fn rid(id: EntityId) -> Value {
    json!({ "$ref": id.to_string() })
}
fn note(e: &mut Engine, title: &str) -> EntityId {
    create(
        e,
        "synap.workspace/note@1",
        json!({ "title": title, "text": "" }),
    )
}
fn todo(e: &mut Engine, title: &str, subject: Option<EntityId>) -> EntityId {
    let mut v = json!({ "title": title });
    if let Some(s) = subject {
        v["subject"] = rid(s);
    }
    create(e, "synap.workspace/todo@1", v)
}
fn attach(e: &mut Engine, b: EntityId, a: EntityId) {
    write(
        e,
        b,
        "std/AttachedTo",
        "set_subject",
        json!({ "subject": rid(a) }),
    );
}
fn done(e: &mut Engine, b: EntityId, v: bool) {
    write(e, b, "std/Checkable", "set_done", json!({ "done": v }));
}

fn id_of(v: &Value) -> String {
    v.get("$ref")
        .and_then(Value::as_str)
        .or(v.as_str())
        .expect("entity id")
        .to_owned()
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}
fn ids(rows: &[Value]) -> Vec<String> {
    sorted(rows.iter().map(|r| id_of(&r["id"])).collect())
}
fn row_of(rows: &[Value], id: EntityId) -> &Value {
    let id = id.to_string();
    rows.iter()
        .find(|r| id_of(&r["id"]) == id)
        .expect("row by id")
}
fn values_at(e: &Engine, root: &str, projection: &str, prefix: Value) -> Vec<Value> {
    let body = json!({ "queries": { "q": { "projection": projection, "prefix": prefix } } });
    read_group_at(e, &body, root).expect("read_group")["results"]["q"]["rows"]
        .as_array()
        .expect("projection rows")
        .iter()
        .map(|r| r["value"].clone())
        .collect()
}
#[test]
fn member_windows_keep_context_order_and_follow_independent_previews() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = note(&mut e, "旧标题");
    let b = create(&mut e, "std/record@1", json!({"body":"鸟".repeat(70)}));
    let k = create(&mut e, "std/context@1", json!({"title":"观察"}));
    let l = create(&mut e, "std/context@1", json!({"title":"周末"}));
    for (ctx, member) in [(k, b), (k, a), (l, a)] {
        write(
            &mut e,
            ctx,
            "std/Context",
            "add_member",
            json!({"member":rid(member)}),
        );
    }
    let members =
        |e: &Engine, ctx| values_at(e, MAIN_ROOT, "synap.workspace/members", json!([rid(ctx)]));
    let preview =
        |e: &Engine, id| values_at(e, MAIN_ROOT, "synap.workspace/previews", json!([rid(id)]));
    let entries = members(&e, k);
    let recorded = e.get_entity(k).unwrap();
    let ordered: Vec<_> = entries.iter().map(|row| &row["id"]).collect();
    assert_eq!(
        json!(ordered),
        recorded["traits"]["std/Context@1"]["members"]
    );
    assert_eq!(ids(&entries), sorted(vec![a.to_string(), b.to_string()]));
    assert_eq!(ids(&members(&e, l)), [a.to_string()]);
    let long = &preview(&e, b)[0];
    assert_eq!(long["excerpt"], "鸟".repeat(53));
    assert!(long["traits"].get("std/HasText@1").is_none());
    write(
        &mut e,
        a,
        "std/Titled",
        "set_title",
        json!({"title":"新标题"}),
    );
    assert_eq!(
        preview(&e, a)[0]["traits"]["std/Titled@1"]["title"],
        "新标题"
    );
    assert_eq!(members(&e, k), entries);
    assert_eq!(e.get_entity(k).unwrap(), recorded);
    write(
        &mut e,
        k,
        "std/Context",
        "remove_member",
        json!({"member":rid(a)}),
    );
    assert_eq!(ids(&members(&e, k)), [b.to_string()]);
    assert_eq!(ids(&members(&e, l)), [a.to_string()]);
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

fn context_todos(e: &Engine, root: &str, context: EntityId) -> Vec<Value> {
    values_at(
        e,
        root,
        "synap.workspace/context_todos",
        json!([rid(context)]),
    )
}

#[test]
fn context_todos_retract_only_the_last_path_and_follow_the_carrier() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = note(&mut e, "report");
    let other = note(&mut e, "new report");
    let b = todo(&mut e, "measure", Some(a));
    let c = check_on(&mut e, a, None);
    let child = todo(&mut e, "one more hop", Some(b));
    let k = create(
        &mut e,
        "std/context@1",
        json!({"title":"K","members":[rid(a),rid(b)]}),
    );
    let l = create(
        &mut e,
        "std/context@1",
        json!({"title":"L","members":[rid(other)]}),
    );
    let rows = |e: &Engine| context_todos(e, MAIN_ROOT, k);
    assert_eq!(
        ids(&rows(&e)),
        sorted(vec![b.to_string(), c.to_string(), child.to_string()])
    );
    assert_eq!(row_of(&rows(&e), c)["title"], "");
    assert_eq!(row_of(&rows(&e), b)["context"], rid(k));
    drop(e);
    let mut e = vault.reopen();
    write(
        &mut e,
        k,
        "std/Context",
        "remove_member",
        json!({"member":rid(b)}),
    );
    // B 仍经 A 可达，C 也还在；更深一层的待办不跟随它们进入 K。
    assert_eq!(ids(&rows(&e)), sorted(vec![b.to_string(), c.to_string()]));
    write(
        &mut e,
        b,
        "std/Titled",
        "set_title",
        json!({"title":"retitled"}),
    );
    assert_eq!(row_of(&rows(&e), b)["title"], "retitled");
    done(&mut e, b, true);
    assert_eq!(ids(&rows(&e)), [c.to_string()]);
    done(&mut e, b, false);
    attach(&mut e, b, other);
    assert_eq!(ids(&rows(&e)), [c.to_string()]);
    assert_eq!(ids(&context_todos(&e, MAIN_ROOT, l)), [b.to_string()]);
    attach(&mut e, b, a);
    write(
        &mut e,
        k,
        "std/Context",
        "add_member",
        json!({"member":rid(b)}),
    );
    let before = rows(&e);
    e.rebuild_projections(MAIN_ROOT).unwrap();
    assert_eq!(rows(&e), before);
    write(&mut e, b, "std/AttachedTo", "detach", json!({}));
    assert_eq!(row_of(&rows(&e), b)["title"], "retitled");
    write(
        &mut e,
        k,
        "std/Context",
        "remove_member",
        json!({"member":rid(b)}),
    );
    assert_eq!(ids(&rows(&e)), [c.to_string()]);
    e.delete(c).unwrap();
    assert!(rows(&e).is_empty());
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

#[test]
fn context_todo_paths_switch_in_one_draft_commit_without_losing_identity() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = note(&mut e, "source");
    let b = todo(&mut e, "task", Some(a));
    let k = create(
        &mut e,
        "std/context@1",
        json!({"title":"K","members":[rid(a)]}),
    );
    let watch = e
        .volume()
        .watch(
            e.projection_namespace("synap.workspace/context_todos")
                .unwrap(),
            KeyWindow::All,
        )
        .unwrap();
    let page = |e: &Engine, root: &str| {
        read_group_at(
            e,
            &json!({"queries":{"q":{
                "projection":"synap.workspace/context_todos", "prefix":[rid(k)]
            }}}),
            root,
        )
        .unwrap()["results"]["q"]["rows"]
            .clone()
    };
    let original = page(&e, MAIN_ROOT);
    assert_eq!(original[0]["value"]["subject"], rid(a));
    for apply in [false, true] {
        let d = e.open_draft().unwrap();
        let root = Volume::draft_root_name(&d);
        e.batch_in_draft(&d, serde_json::from_value(json!([
            {"op":"call","entity":b.to_string(),"trait":"std/AttachedTo@1","method":"detach","args":{}},
            {"op":"call","entity":b.to_string(),"trait":"std/Titled@1","method":"set_title","args":{"title":"replacement"}},
            {"op":"call","entity":k.to_string(),"trait":"std/Context@1","method":"add_member","args":{"member":rid(b)}}
        ])).unwrap()).unwrap();
        let after = page(&e, &root);
        assert_eq!(after.as_array().unwrap().len(), 1);
        assert_eq!(after[0]["key"], original[0]["key"]);
        assert_eq!(after[0]["value"]["id"], rid(b));
        assert_eq!(after[0]["value"]["title"], "replacement");
        assert!(after[0]["value"].get("subject").is_none());
        assert_eq!(page(&e, MAIN_ROOT), original);
        e.rebuild_projections(&root).unwrap();
        assert_eq!(page(&e, &root), after);
        let report = e.changeset(&d, 10).unwrap();
        assert!(
            report["projections"].as_array().unwrap().iter().all(|p| {
                let name = p["name"].as_str().unwrap();
                e.projection_info_at(&root, name).is_ok()
            }),
            "{report}"
        );
        assert!(watch.try_recv().is_none());
        if apply {
            e.apply_draft(&d, false).unwrap();
            assert_eq!(page(&e, MAIN_ROOT), after);
            let event = watch.try_recv().expect("committed cover update");
            assert!(matches!(event.changes.as_slice(), [ProjChange::Put { .. }]));
            assert!(watch.try_recv().is_none());
        } else {
            e.undo_draft(&d, 1).unwrap();
            assert_eq!(page(&e, &root), original);
            e.discard_draft(&d).unwrap();
            assert_eq!(page(&e, MAIN_ROOT), original);
        }
    }
    write(
        &mut e,
        k,
        "std/Context",
        "remove_member",
        json!({"member":rid(b)}),
    );
    assert!(context_todos(&e, MAIN_ROOT, k).is_empty());
}

fn attachments(e: &Engine, root: &str) -> Vec<Value> {
    values_at(e, root, "std/attachments", json!([]))
}
fn attached_to(e: &Engine, root: &str, subject: EntityId) -> Vec<Value> {
    values_at(e, root, "std/attachments", json!([rid(subject)]))
}
fn open_todos(e: &Engine) -> Vec<String> {
    sorted(
        values_at(e, MAIN_ROOT, "synap.workspace/todos", json!([]))
            .iter()
            .map(|r| id_of(&r["id"]))
            .collect(),
    )
}
fn links(e: &Engine, root: &str, target: EntityId) -> Vec<Value> {
    let prefix = KeyWindow::Prefix(vec![KeyComponent::asc(KeyScalar::Text(target.to_string()))]);
    e.volume()
        .view(root)
        .unwrap()
        .projection_range(
            &sys_backlinks_namespace(),
            &prefix,
            ScanDir::Forward,
            None,
            20,
        )
        .unwrap()
        .rows
        .into_iter()
        .map(|r| to_json(&CanonicalValue::decode(&r.value).unwrap()))
        .collect()
}

fn check_on(e: &mut Engine, source: EntityId, draft: Option<&str>) -> EntityId {
    e.attach_in(
        source,
        &trait_id("std/Checkable"),
        None,
        CanonicalValue::map(),
        draft,
    )
    .unwrap()
}

#[test]
fn capabilities_belong_to_each_carrier_and_links_are_one_hop() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = create(
        &mut e,
        "std/record@1",
        json!({"body":"original", "attributes":{"done":true}}),
    );
    let saved = e.get_entity(a).unwrap();
    assert_eq!(saved["traits"]["std/HasText@1"]["body"], "original");
    assert_eq!(
        saved["traits"]["std/Attributes@1"]["attributes"]["done"],
        true
    );
    assert!(saved["traits"].get("std/Checkable@1").is_none());
    let own = todo(&mut e, "standalone", None);
    let intrinsic = e.get_entity(own).unwrap();
    assert_eq!(intrinsic["traits"]["std/Titled@1"]["title"], "standalone");
    assert_eq!(intrinsic["traits"]["std/Checkable@1"]["done"], false);
    assert!(intrinsic["traits"].get("std/AttachedTo@1").is_none());
    let b = check_on(&mut e, a, None);
    let checked = e.get_entity(b).unwrap();
    assert_eq!(checked["schema"], "std/check@1");
    assert_eq!(checked["traits"]["std/AttachedTo@1"]["subject"], rid(a));
    assert_eq!(checked["traits"]["std/Checkable@1"]["done"], false);
    assert!(checked["fields"].get("title").is_none());
    assert!(checked["traits"].get("std/HasText@1").is_none());
    assert!(checked["traits"].get("std/Titled@1").is_none());
    let c = check_on(&mut e, b, None);
    let nested = e.get_entity(c).unwrap();
    assert_eq!(e.get_entity(b).unwrap(), checked);
    for (source, carrier) in [(a, b), (b, c)] {
        let rows = attached_to(&e, MAIN_ROOT, source);
        assert_eq!(ids(&rows), [carrier.to_string()]);
        assert!(rows[0].get("title").is_none());
        let refs = e
            .rows_at(
                MAIN_ROOT,
                "sys/backlinks",
                Some(&[KeyScalar::Ref(source)]),
                10,
            )
            .unwrap();
        assert_eq!(refs, links(&e, MAIN_ROOT, source));
        assert_eq!(ids(&refs), [carrier.to_string()]);
        let tasks = values_at(&e, MAIN_ROOT, "synap.workspace/todos", json!([]));
        assert_eq!(row_of(&tasks, carrier)["subject"], rid(source));
    }
    assert!(e
        .write(
            a,
            &trait_id("std/Checkable"),
            "set_done",
            &canon(json!({"done":true}))
        )
        .is_err());
    done(&mut e, b, true);
    assert_eq!(open_todos(&e), sorted(vec![own.to_string(), c.to_string()]));
    assert_eq!(e.get_entity(a).unwrap(), saved);
    assert_eq!(e.get_entity(c).unwrap(), nested);
    write(&mut e, b, "std/AttachedTo", "detach", json!({}));
    assert!(attached_to(&e, MAIN_ROOT, a).is_empty());
    assert!(links(&e, MAIN_ROOT, a).is_empty());
    let detached = e.get_entity(b).unwrap();
    assert!(detached["traits"].get("std/AttachedTo@1").is_none());
    assert_eq!(detached["traits"]["std/Checkable@1"]["done"], true);
    assert_eq!(ids(&attached_to(&e, MAIN_ROOT, b)), [c.to_string()]);
    attach(&mut e, b, own);
    assert_eq!(row_of(&attached_to(&e, MAIN_ROOT, own), b)["done"], true);
    assert!(e.issues().is_empty(), "{:?}", e.issues());
}

#[test]
fn attachment_tracks_the_source_and_replays_with_the_same_id() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = note(&mut e, "A");
    let draft = e.open_draft().unwrap();
    let b = check_on(&mut e, a, Some(&draft));
    assert!(attached_to(&e, MAIN_ROOT, a).is_empty());
    let root = Volume::draft_root_name(&draft);
    assert_eq!(ids(&attached_to(&e, &root, a)), [b.to_string()]);
    note(&mut e, "unrelated");
    assert_eq!(
        e.apply_draft(&draft, true).unwrap(),
        synap_runtime::DraftApply::Applied
    );
    assert_eq!(ids(&attached_to(&e, MAIN_ROOT, a)), [b.to_string()]);
    let draft = e.open_draft().unwrap();
    let c = check_on(&mut e, a, Some(&draft));
    write(
        &mut e,
        a,
        "std/Titled",
        "set_title",
        json!({"title":"changed"}),
    );
    assert_eq!(
        e.apply_draft(&draft, true).unwrap(),
        synap_runtime::DraftApply::Warning {
            entities: vec![a.to_string()]
        }
    );
    assert!(e.get_entity(c).is_err());
    e.delete(a).unwrap();
    assert!(
        matches!(e.apply_draft(&draft, true), Err(synap_runtime::EngineError::Deleted(id)) if id == a)
    );
    assert!(e.get_entity(c).is_err());
    assert_eq!(ids(&attached_to(&e, MAIN_ROOT, a)), [b.to_string()]);
    e.discard_draft(&draft).unwrap();
}

#[test]
fn batch_can_bind_an_attachment_without_publishing_a_partial_chain() {
    let vault = Vault::new();
    let mut e = vault.create();
    let draft = e.open_draft().unwrap();
    let ops = json!([
        {"op":"construct", "schema":"std/record@1", "args":{"body":"original"}, "bind":"a"},
        {"op":"attach", "entity":"a", "trait":"std/Checkable@1", "bind":"b"},
        {"op":"call", "entity":"b", "trait":"std/Checkable@1", "method":"set_done", "args":{"done":true}}
    ]);
    let mut bad = ops.clone();
    bad[1]["args"] = json!({"subject":rid(EntityId::new())});
    let before = e.volume().draft_root_hex(&draft).unwrap();
    let failure = e
        .batch_in_draft(&draft, serde_json::from_value(bad).unwrap())
        .unwrap_err();
    assert!(failure.to_string().contains("batch op 1"), "{failure}");
    assert_eq!(e.volume().draft_root_hex(&draft).unwrap(), before);
    let output = e
        .batch_in_draft(&draft, serde_json::from_value(ops).unwrap())
        .unwrap();
    let result = &output["results"];
    let a = id_of(&result[0]["entity"]).parse().unwrap();
    let b = id_of(&result[1]["entity"]).parse().unwrap();
    assert_eq!(result[1]["entity"], result[2]["entity"]);
    assert!(e.get_entity(a).is_err());
    note(&mut e, "unrelated");
    assert_eq!(
        e.apply_draft(&draft, true).unwrap(),
        synap_runtime::DraftApply::Applied
    );
    assert_eq!(row_of(&attached_to(&e, MAIN_ROOT, a), b)["done"], true);
    assert!(open_todos(&e).is_empty());
}

const RATING: &str = r#"
plugin "test.rating" { api = 1 }
trait "test.rating/Rateable@1" {
  read = { score = "i64" },
  write = { rate = { args = { score = "i64" } } },
}
component "test.rating/Rating@1" {
  fields = { score = "i64" },
  merge = "lww",
  impl = {
    ["test.rating/Rateable@1"] = {
      extract = function(r)
        if r.subject then error("leaked relationship") end
        if r.score >= 0 then return { score = r.score } end
      end,
      rate = function(r, a)
        if r.subject then error("leaked relationship") end
        if a.score == 10 then r.subject = "cannot overwrite a sibling" end
        r.score = a.score
        return r
      end,
    },
  },
  construct = function(a) return { score = a.score } end,
}
schema "test.rating/rating" {
  compose = { rating = "test.rating/Rating@1", target = "std/Attachment@1" },
  args = { source = "ref", score = "i64", redirect = "ref?" },
  entry = { label = "Rate", subject = "source", requires = "std/HasText@1", provides = "test.rating/Rateable@1" },
  construct = function(a) return { score = a.score, subject = a.redirect or a.source } end,
}
"#;

#[test]
fn plugin_component_owns_only_its_fields_and_must_fulfil_its_entry() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = note(&mut e, "article");
    let other = todo(&mut e, "no text", None);
    let rate = trait_id("test.rating/Rateable");
    let draft = e.open_draft().unwrap();
    e.stage_plugin(&draft, RATING.as_bytes()).unwrap();
    assert!(e
        .attach_in(a, &rate, None, canon(json!({"score":1})), None)
        .is_err());
    let b = e
        .attach_in(a, &rate, None, canon(json!({"score":3})), Some(&draft))
        .unwrap();
    e.apply_draft(&draft, false).unwrap();
    drop(e);
    let mut e = vault.reopen();
    assert_eq!(
        e.schema_info("test.rating/rating@1").unwrap()["construct"]["entry"]["provides"],
        "test.rating/Rateable@1"
    );
    let before = e.volume().root(MAIN_ROOT).unwrap();
    for (target, args) in [
        (other, json!({"score":3})),
        (a, json!({"score":-1})),
        (a, json!({"score":1, "redirect":rid(other)})),
        (a, json!({"score":1, "source":rid(other)})),
    ] {
        assert!(e.attach_in(target, &rate, None, canon(args), None).is_err());
    }
    assert!(e
        .write(b, &rate, "rate", &canon(json!({"score":10})))
        .is_err());
    assert_eq!(e.volume().root(MAIN_ROOT).unwrap(), before);
    write(
        &mut e,
        b,
        "test.rating/Rateable",
        "rate",
        json!({"score":7}),
    );
    assert_eq!(ids(&attached_to(&e, MAIN_ROOT, a)), [b.to_string()]);
    attach(&mut e, b, other);
    assert_eq!(ids(&attached_to(&e, MAIN_ROOT, other)), [b.to_string()]);
    write(&mut e, b, "std/AttachedTo", "detach", json!({}));
    assert!(attached_to(&e, MAIN_ROOT, other).is_empty());
    assert_eq!(
        e.get_entity(b).unwrap()["traits"]["test.rating/Rateable@1"]["score"],
        7
    );
}

#[test]
fn ambiguous_providers_require_selection_and_cannot_bypass_instance_requirements() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = note(&mut e, "article");
    let b = check_on(&mut e, a, None);
    let other = name("test.alt/check@1");
    let ck = trait_id("std/Checkable");
    let plugin = br#"
plugin "test.alt" { api = 1 }
schema "test.alt/check" {
  compose = { state = "std/Check@1", source = "std/Attachment@1" },
  args = { target = "ref" },
  entry = { label = "Check", subject = "target", provides = "std/Checkable@1", requires = "std/AttachedTo@1" },
  construct = function(a) return { subject = a.target, done = false } end,
}
"#;
    let draft = e.open_draft().unwrap();
    e.stage_plugin(&draft, plugin).unwrap();
    e.apply_draft(&draft, false).unwrap();
    let err = e
        .attach_in(b, &ck, None, CanonicalValue::map(), None)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("std/check@1") && err.contains("test.alt/check@1"),
        "{err}"
    );
    assert!(attached_to(&e, MAIN_ROOT, b).is_empty());
    let c = e
        .attach_in(b, &ck, Some(&other), CanonicalValue::map(), None)
        .unwrap();
    assert_eq!(e.get_entity(c).unwrap()["schema"], "test.alt/check@1");
    write(&mut e, b, "std/AttachedTo", "detach", json!({}));
    assert!(e
        .attach_in(b, &ck, Some(&other), CanonicalValue::map(), None)
        .is_err());
    let d = check_on(&mut e, b, None);
    assert_eq!(e.get_entity(d).unwrap()["schema"], "std/check@1");
}
#[test]
fn attachments_follow_subjects_checks_and_backlinks() {
    let vault = Vault::new();
    let mut e = vault.create();
    let a = create(&mut e, "std/record@1", json!({ "body": "A" }));
    let c = note(&mut e, "C");
    let solo = todo(&mut e, "solo", None);
    let before = e.get_entity(a).unwrap();
    assert!(e.issues().is_empty(), "{:?}", e.issues());
    let b1 = todo(&mut e, "one", Some(a));
    let b2 = todo(&mut e, "two", Some(a));
    let all = attachments(&e, MAIN_ROOT);
    assert_eq!(ids(&all), sorted(vec![b1.to_string(), b2.to_string()]));
    assert!(all.iter().all(|r| id_of(&r["id"]) != solo.to_string()));
    let rows = attached_to(&e, MAIN_ROOT, a);
    for row in &rows {
        assert_eq!(id_of(&row["subject"]), a.to_string());
        assert_eq!(row["schema"], "synap.workspace/todo@1");
        assert_eq!(row["done"], false);
    }
    assert_eq!(row_of(&rows, b1)["title"], "one");
    assert_eq!(row_of(&rows, b2)["title"], "two");
    let ctx = create(
        &mut e,
        "std/context@1",
        json!({ "title": "ctx", "members": [rid(a)] }),
    );
    let backlinks = values_at(&e, MAIN_ROOT, "sys/backlinks", json!([rid(a)]));
    assert_eq!(backlinks, links(&e, MAIN_ROOT, a));
    assert_eq!(row_of(&backlinks, ctx)["field"], "members");
    assert_eq!(row_of(&backlinks, b1)["field"], "subject");
    assert_eq!(
        ids(&values_at(
            &e,
            MAIN_ROOT,
            "sys/backlinks",
            json!([rid(a), "subject"])
        )),
        ids(&rows)
    );
    assert_eq!(
        ids(&attachments(&e, MAIN_ROOT)),
        sorted(vec![b1.to_string(), b2.to_string()])
    );
    assert_eq!(
        e.get_entity(a).unwrap(),
        before,
        "attaching must not write the subject"
    );
    attach(&mut e, b1, c);
    assert_eq!(ids(&attached_to(&e, MAIN_ROOT, a)), vec![b2.to_string()]);
    assert_eq!(ids(&attached_to(&e, MAIN_ROOT, c)), vec![b1.to_string()]);
    write(&mut e, b1, "std/AttachedTo", "detach", json!({}));
    assert!(attached_to(&e, MAIN_ROOT, c).is_empty());
    attach(&mut e, b1, a);
    assert_eq!(
        ids(&attached_to(&e, MAIN_ROOT, a)),
        sorted(vec![b1.to_string(), b2.to_string()])
    );
    assert_eq!(
        open_todos(&e),
        sorted(vec![solo.to_string(), b1.to_string(), b2.to_string()])
    );
    done(&mut e, b1, true);
    assert_eq!(row_of(&attached_to(&e, MAIN_ROOT, a), b1)["done"], true);
    assert_eq!(
        open_todos(&e),
        sorted(vec![solo.to_string(), b2.to_string()])
    );
    write(
        &mut e,
        b1,
        "std/Titled",
        "set_title",
        json!({"title":"renamed"}),
    );
    assert_eq!(
        row_of(&attached_to(&e, MAIN_ROOT, a), b1)["title"],
        "renamed"
    );
    done(&mut e, b1, false);
    assert_eq!(row_of(&attached_to(&e, MAIN_ROOT, a), b1)["done"], false);
    assert_eq!(
        open_todos(&e),
        sorted(vec![solo.to_string(), b1.to_string(), b2.to_string()])
    );
}

#[test]
fn attachments_draft_discard_and_apply() {
    for apply in [false, true] {
        let vault = Vault::new();
        let mut e = vault.create();
        let a = note(&mut e, "A");
        let b = todo(&mut e, "draft", None);
        let draft = e.open_draft().unwrap();
        let root = Volume::draft_root_name(&draft);
        write_draft(
            &mut e,
            &draft,
            b,
            "std/AttachedTo",
            "set_subject",
            json!({ "subject": rid(a) }),
        );
        assert!(attached_to(&e, MAIN_ROOT, a).is_empty());
        assert_eq!(ids(&attached_to(&e, &root, a)), vec![b.to_string()]);
        if apply {
            e.apply_draft(&draft, false).unwrap();
        } else {
            e.discard_draft(&draft).unwrap();
        }
        let got = ids(&attached_to(&e, MAIN_ROOT, a));
        assert_eq!(
            got,
            if apply {
                vec![b.to_string()]
            } else {
                Vec::new()
            }
        );
    }
}

#[test]
fn attachments_survive_reopen_and_rebuild() {
    let vault = Vault::new();
    let (a, before) = {
        let mut e = vault.create();
        let a = note(&mut e, "A");
        let _ = todo(&mut e, "kept", Some(a));
        let before = attached_to(&e, MAIN_ROOT, a);
        assert_eq!(before.len(), 1);
        (a, before)
    };
    let mut e = vault.reopen();
    assert_eq!(
        attached_to(&e, MAIN_ROOT, a),
        before,
        "projection persists across reopen"
    );
    e.rebuild_projections(MAIN_ROOT).unwrap();
    assert_eq!(
        attached_to(&e, MAIN_ROOT, a),
        before,
        "rebuild matches source"
    );
    e.delete(a).unwrap();
    assert_eq!(
        attached_to(&e, MAIN_ROOT, a),
        before,
        "deleting a source must not detach its tasks"
    );
    let id = id_of(&before[0]["id"]);
    assert_eq!(open_todos(&e), vec![id.clone()]);
    e.delete(id.parse().unwrap()).unwrap();
    assert!(attached_to(&e, MAIN_ROOT, a).is_empty());
    assert!(open_todos(&e).is_empty());
}
