//! 投影行的成员反查。公开投影的每行若在覆盖值顶层带上 `id = ref(entity)`，
//! 就在同根的私有伴随命名空间里留下一条以该实体首分量、后接原始逻辑键与
//! 原始物理后缀的条目；`locate`/`contains` 只走这段前缀，不扫公共树。

use std::collections::BTreeSet;

use synap_core::{
    CanonicalValue, Direction, EntityId, IndexKey, KeyComponent, KeyScalar, ProjNamespace,
};
use synap_store::{KeyBound, KeyWindow, ScanDir, View};

use crate::engine::{sys_timeline_namespace, EngineError};
use crate::projection::INTERNAL;
use crate::sys_backlinks_namespace;

/// 私有成员反查索引的命名空间前缀。
const MEMBERS: &str = "members/";
/// 逐页读取伴随树，避免一次把大量成员行装入内存。
const PAGE: usize = 256;

/// 公开投影命名空间对应的私有成员反查命名空间。
pub(crate) fn companion(namespace: &ProjNamespace) -> ProjNamespace {
    ProjNamespace {
        proj_id: format!("{INTERNAL}{MEMBERS}{}", namespace.proj_id),
        def_hash: namespace.def_hash,
    }
}

/// 覆盖值顶层 `id` 若是带类型的实体引用，返回它。
pub(crate) fn covering_id(bytes: &[u8]) -> Option<EntityId> {
    let Ok(CanonicalValue::Map(map)) = CanonicalValue::decode(bytes) else {
        return None;
    };
    match map.get("id") {
        Some(CanonicalValue::Ref(entity)) => Some(*entity),
        _ => None,
    }
}

/// 给一行公开投影组装它的私有成员条目。
///
/// 首分量是带类型的覆盖值 `id`，中间原样保留公开行逻辑键（含方向与标量类型），
/// 末分量保留公开行的物理后缀，避免同一逻辑键下不同来源的行在伴随树里相撞。
pub(crate) fn entry(public: &IndexKey, member: EntityId) -> IndexKey {
    let mut parts = Vec::with_capacity(public.parts.len() + 2);
    parts.push(KeyComponent::asc(KeyScalar::Ref(member)));
    parts.extend(public.parts.iter().cloned());
    parts.push(KeyComponent::asc(KeyScalar::Ref(public.entity)));
    IndexKey::new(parts, member)
}

fn decode_entry(key: &IndexKey) -> Option<(IndexKey, EntityId)> {
    let (first, rest) = key.parts.split_first()?;
    let (last, middle) = rest.split_last()?;
    if first.direction != Direction::Ascending || last.direction != Direction::Ascending {
        return None;
    }
    let (KeyScalar::Ref(member), KeyScalar::Ref(entity)) = (&first.scalar, &last.scalar) else {
        return None;
    };
    Some((IndexKey::new(middle.to_vec(), *entity), *member))
}

fn starts_with(parts: &[KeyComponent], prefix: &[KeyComponent]) -> bool {
    parts.len() >= prefix.len()
        && parts
            .iter()
            .zip(prefix)
            .all(|(got, want)| got.direction == want.direction && got.scalar == want.scalar)
}

fn is_known_builtin(namespace: &ProjNamespace) -> bool {
    *namespace == sys_timeline_namespace() || *namespace == sys_backlinks_namespace()
}

fn missing_companion() -> EngineError {
    EngineError::Draft(
        "this pre-upgrade draft has no membership index; use a cursor or open a new draft"
            .to_owned(),
    )
}

/// 找出某实体在指定投影、指定键前缀下的全部现有行键。
///
/// `sys/timeline` 与 `sys/backlinks` 直接从实体头块出处推导；其余公开投影走
/// 私有成员索引。返回的键按逻辑键排序且已核对在公开投影中存在；缺少伴随树且
/// 前缀下确有公开行的旧草稿返回明确错误，不在此做全表扫描。
pub(crate) fn locate(
    view: &View,
    namespace: &ProjNamespace,
    prefix: &[KeyComponent],
    entity: EntityId,
) -> Result<Vec<IndexKey>, EngineError> {
    if *namespace == sys_timeline_namespace() {
        return timeline_locate(view, namespace, prefix, entity);
    }
    if *namespace == sys_backlinks_namespace() {
        return backlinks_locate(view, namespace, prefix, entity);
    }
    let companion_ns = companion(namespace);
    if !view.projection_exists(&companion_ns)? {
        if !view.projection_exists(namespace)? || !has_public_rows(view, namespace, prefix)? {
            return Ok(Vec::new());
        }
        return Err(missing_companion());
    }
    let mut lead = Vec::with_capacity(prefix.len() + 1);
    lead.push(KeyComponent::asc(KeyScalar::Ref(entity)));
    lead.extend_from_slice(prefix);
    let window = KeyWindow::Prefix(lead);
    let mut from: Option<KeyBound> = None;
    let mut found = BTreeSet::new();
    loop {
        let page = view.projection_range(
            &companion_ns,
            &window,
            ScanDir::Forward,
            from.as_ref(),
            PAGE,
        )?;
        if page.rows.is_empty() {
            break;
        }
        for row in page.rows {
            let Some((public, member)) = decode_entry(&row.key) else {
                continue;
            };
            if member != entity || !starts_with(&public.parts, prefix) {
                continue;
            }
            if view.projection_get(namespace, &public)?.is_some() {
                found.insert(public);
            }
        }
        let Some(resume) = page.resume else {
            break;
        };
        from = Some(KeyBound::Exclusive(resume));
    }
    Ok(found.into_iter().collect())
}

/// 该投影前缀下是否存在属于 `entity` 的现有行。健康的伴随树只按前缀最多
/// 读取一行，不收集该实体的全部行；缺索引的旧草稿按 [`locate`] 同样报错。
pub(crate) fn contains(
    view: &View,
    namespace: &ProjNamespace,
    prefix: &[KeyComponent],
    entity: EntityId,
) -> Result<bool, EngineError> {
    if is_known_builtin(namespace) {
        return Ok(!locate(view, namespace, prefix, entity)?.is_empty());
    }
    let companion_ns = companion(namespace);
    if !view.projection_exists(&companion_ns)? {
        if !view.projection_exists(namespace)? || !has_public_rows(view, namespace, prefix)? {
            return Ok(false);
        }
        return Err(missing_companion());
    }
    let mut lead = Vec::with_capacity(prefix.len() + 1);
    lead.push(KeyComponent::asc(KeyScalar::Ref(entity)));
    lead.extend_from_slice(prefix);
    let window = KeyWindow::Prefix(lead);
    let mut from: Option<KeyBound> = None;
    loop {
        let page =
            view.projection_range(&companion_ns, &window, ScanDir::Forward, from.as_ref(), 1)?;
        let Some(row) = page.rows.first() else {
            return Ok(false);
        };
        if let Some((public, member)) = decode_entry(&row.key) {
            if member == entity
                && starts_with(&public.parts, prefix)
                && view.projection_get(namespace, &public)?.is_some()
            {
                return Ok(true);
            }
        }
        let Some(resume) = page.resume else {
            return Ok(false);
        };
        from = Some(KeyBound::Exclusive(resume));
    }
}

fn has_public_rows(
    view: &View,
    namespace: &ProjNamespace,
    prefix: &[KeyComponent],
) -> Result<bool, EngineError> {
    let window = KeyWindow::Prefix(prefix.to_vec());
    Ok(!view
        .projection_range(namespace, &window, ScanDir::Forward, None, 1)?
        .rows
        .is_empty())
}

fn timeline_locate(
    view: &View,
    namespace: &ProjNamespace,
    prefix: &[KeyComponent],
    entity: EntityId,
) -> Result<Vec<IndexKey>, EngineError> {
    let blocks = entity_blocks(view, entity)?;
    let Some((key, _)) = crate::engine::sys_timeline_row(entity, &blocks) else {
        return Ok(Vec::new());
    };
    if !starts_with(&key.parts, prefix) {
        return Ok(Vec::new());
    }
    if view.projection_get(namespace, &key)?.is_some() {
        Ok(vec![key])
    } else {
        Ok(Vec::new())
    }
}

fn backlinks_locate(
    view: &View,
    namespace: &ProjNamespace,
    prefix: &[KeyComponent],
    entity: EntityId,
) -> Result<Vec<IndexKey>, EngineError> {
    let blocks = entity_blocks(view, entity)?;
    let mut normalized = prefix.to_vec();
    crate::engine::normalize_prefix(&namespace.proj_id, &mut normalized);
    let mut found = BTreeSet::new();
    for (key, _) in crate::engine::sys_backlinks_rows(entity, &blocks) {
        if !starts_with(&key.parts, &normalized) {
            continue;
        }
        if view.projection_get(namespace, &key)?.is_some() {
            found.insert(key);
        }
    }
    Ok(found.into_iter().collect())
}

fn entity_blocks(view: &View, entity: EntityId) -> Result<Vec<synap_core::Block>, EngineError> {
    let mut blocks = Vec::new();
    for hash in view.heads(&entity)? {
        if let Some(block) = view.block(&hash)? {
            blocks.push(block);
        }
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use serde_json::{json, Value};
    use synap_core::{EntityId, IndexKey, KeyComponent, KeyScalar, ProjNamespace, TraitId};
    use synap_store::{
        CommitBatch, MasterCustody, ProjectionDriver, StoreError, Volume, World, MAIN_ROOT,
    };

    use super::{companion, contains, locate};
    use crate::engine::{sys_timeline_namespace, EngineError};
    use crate::STDLIB;
    use crate::{from_json, sys_backlinks_namespace, Engine, VersionedName};

    const WORKSPACE: &[u8] = include_bytes!("../../synap-engine/src/workspace.lua");

    const ITEMS: &str = r#"
plugin "test.members" { api = 1 }
trait "test.members/Item@1" {
  read = { label = "text", group = "text", pos = "i64" },
  write = {
    set_group = { args = { group = "text" } },
    set_label = { args = { label = "text" } },
  },
}
schema "test.members/item" {
  fields = { label = "text", group = "text", pos = "i64" },
  merge = { label = "lww", group = "lww", pos = "lww" },
  args = { label = "text", group = "text", pos = "i64" },
  construct = function(a) return { label = a.label, group = a.group, pos = a.pos } end,
}
impl "test.members/Item@1" {
  schema = "test.members/item@1",
  extract = function(r) return { label = r.label, group = r.group, pos = r.pos } end,
  set_group = function(r, a) r.group = a.group; return r end,
  set_label = function(r, a) r.label = a.label; return r end,
}
projection "test.members/by_group" {
  from = "test.members/Item@1",
  map = function(t)
    return { t.Item.group, t.Item.pos }, { id = t.id, label = t.Item.label }
  end,
  index = true,
}
projection "test.members/plain" {
  from = "test.members/Item@1",
  map = function(t) return { t.Item.label }, { label = t.Item.label } end,
  index = true,
}
projection "test.members/multi" {
  from = "test.members/Item@1",
  flat_map = function(t)
    local v = t.Item
    return {
      { key = { "a", v.pos }, value = { id = t.id, label = v.label } },
      { key = { "b", v.pos }, value = { id = t.id, label = v.label } },
    }
  end,
  index = true,
}
projection "test.members/totals" {
  from = "test.members/Item@1",
  map = function(t) return { t.Item.group }, t.Item.pos end,
  aggregate = "sum",
  index = true,
}
"#;

    const BY_GROUP: &str = "test.members/by_group";
    const PLAIN: &str = "test.members/plain";
    const MULTI: &str = "test.members/multi";
    const TOTALS: &str = "test.members/totals";
    const MEMBERS: &str = "synap.workspace/members";
    const CONTEXTS: &str = "synap.workspace/contexts";

    struct Vault(PathBuf);

    impl Vault {
        fn new(tag: &str) -> Self {
            Self(std::env::temp_dir().join(format!("synap-members-{tag}-{}.redb", EntityId::new())))
        }

        fn open(&self) -> Engine {
            Engine::open_with_workers(
                Volume::create(&self.0, MasterCustody::Embedded)
                    .unwrap()
                    .volume,
                &[STDLIB.as_bytes(), WORKSPACE, ITEMS.as_bytes()],
                1,
                1,
            )
            .unwrap()
        }

        fn reopen(&self) -> Engine {
            Engine::open_with_workers(
                Volume::open(&self.0, None).unwrap(),
                &[STDLIB.as_bytes(), WORKSPACE, ITEMS.as_bytes()],
                1,
                1,
            )
            .unwrap()
        }
    }

    impl Drop for Vault {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("redb.lock"));
        }
    }

    fn canon(value: Value) -> synap_core::CanonicalValue {
        from_json(&value).unwrap()
    }

    fn name(text: &str) -> VersionedName {
        VersionedName::parse(text).unwrap()
    }

    fn trait_id(text: &str) -> TraitId {
        TraitId::parse(text, 1).unwrap()
    }

    fn item(engine: &mut Engine, label: &str, group: &str, pos: i64) -> EntityId {
        engine
            .create(
                &name("test.members/item@1"),
                &canon(json!({ "label": label, "group": group, "pos": pos })),
            )
            .unwrap()
    }

    fn context(engine: &mut Engine, title: &str) -> EntityId {
        engine
            .create(&name("std/context@1"), &canon(json!({ "title": title })))
            .unwrap()
    }

    fn add_member(engine: &mut Engine, ctx: EntityId, member: EntityId) {
        engine
            .write(
                ctx,
                &trait_id("std/Context"),
                "add_member",
                &canon(json!({ "member": { "$ref": member.to_string() } })),
            )
            .unwrap();
    }

    fn remove_member(engine: &mut Engine, ctx: EntityId, member: EntityId) {
        engine
            .write(
                ctx,
                &trait_id("std/Context"),
                "remove_member",
                &canon(json!({ "member": { "$ref": member.to_string() } })),
            )
            .unwrap();
    }

    fn namespace(engine: &Engine, root: &str, projection: &str) -> ProjNamespace {
        engine.projection_namespace_at(root, projection).unwrap()
    }

    fn find(
        engine: &Engine,
        root: &str,
        projection: &str,
        prefix: &[KeyComponent],
        entity: EntityId,
    ) -> Result<Vec<IndexKey>, EngineError> {
        let ns = namespace(engine, root, projection);
        let view = engine.volume().view(root).unwrap();
        locate(&view, &ns, prefix, entity)
    }

    fn has(engine: &Engine, projection: &str, prefix: &[KeyComponent], entity: EntityId) -> bool {
        let ns = namespace(engine, MAIN_ROOT, projection);
        let view = engine.volume().view(MAIN_ROOT).unwrap();
        contains(&view, &ns, prefix, entity).unwrap()
    }

    fn ref_part(id: EntityId) -> KeyComponent {
        KeyComponent::asc(KeyScalar::Ref(id))
    }

    fn text_part(text: &str) -> KeyComponent {
        KeyComponent::asc(KeyScalar::Text(text.to_owned()))
    }

    #[test]
    fn member_rows_follow_direct_flat_and_prefixed_projections() {
        let vault = Vault::new("rows");
        let mut engine = vault.open();
        let a = item(&mut engine, "alpha", "g1", 7);
        let b = item(&mut engine, "beta", "g1", 8);

        // Direct entity-source projection: top-level typed id identifies the entity.
        let keys = find(&engine, MAIN_ROOT, BY_GROUP, &[], a).unwrap();
        assert_eq!(keys.len(), 1, "{keys:?}");
        assert_eq!(
            keys[0].parts,
            vec![text_part("g1"), KeyComponent::asc(KeyScalar::Int(7))]
        );
        assert_eq!(keys[0].entity, a);
        assert!(has(&engine, BY_GROUP, &[], a));
        assert!(!has(&engine, BY_GROUP, &[], EntityId::new()));

        // Key prefix restricts to the same row and rejects another group/position.
        assert_eq!(
            find(&engine, MAIN_ROOT, BY_GROUP, &[text_part("g1")], a).unwrap(),
            keys
        );
        assert!(find(&engine, MAIN_ROOT, BY_GROUP, &[text_part("g2")], a)
            .unwrap()
            .is_empty());
        assert!(!has(&engine, BY_GROUP, &[text_part("g2")], a));

        // Non-entity value (no top-level id ref) does not populate the companion.
        assert!(find(&engine, MAIN_ROOT, PLAIN, &[], a).unwrap().is_empty());
        assert!(!has(&engine, PLAIN, &[], a));
        assert!(find(&engine, MAIN_ROOT, PLAIN, &[text_part("alpha")], a)
            .unwrap()
            .is_empty());

        // flat_map gives one entity several rows; locate returns all matching keys.
        let multi = find(&engine, MAIN_ROOT, MULTI, &[], b).unwrap();
        assert_eq!(multi.len(), 2, "{multi:?}");
        assert!(multi.iter().all(|key| key.entity == b));
        assert!(multi
            .iter()
            .any(|key| key.parts[0].scalar == KeyScalar::Text("a".into())));
        assert!(multi
            .iter()
            .any(|key| key.parts[0].scalar == KeyScalar::Text("b".into())));
        assert!(has(&engine, MULTI, &[text_part("a")], b));
        assert!(!has(&engine, MULTI, &[text_part("a")], EntityId::new()));
        // Aggregate rows have no top-level id; an empty companion answers without error.
        assert!(find(&engine, MAIN_ROOT, TOTALS, &[text_part("g1")], a)
            .unwrap()
            .is_empty());
        assert!(!has(&engine, TOTALS, &[text_part("g1")], a));
    }

    #[test]
    fn member_index_tracks_edits_deletes_and_reopen() {
        let vault = Vault::new("lifecycle");
        let mut engine = vault.open();
        let id = item(&mut engine, "alpha", "g1", 7);
        let old = find(&engine, MAIN_ROOT, BY_GROUP, &[], id).unwrap();
        assert_eq!(old.len(), 1);
        let old_key = old[0].clone();

        // Changing a logical key removes the old companion entry and adds the new one.
        engine
            .write(
                id,
                &trait_id("test.members/Item"),
                "set_group",
                &canon(json!({ "group": "g2" })),
            )
            .unwrap();
        let moved = find(&engine, MAIN_ROOT, BY_GROUP, &[], id).unwrap();
        assert_eq!(moved.len(), 1);
        assert_ne!(moved[0], old_key);
        assert_eq!(
            moved[0].parts,
            vec![text_part("g2"), KeyComponent::asc(KeyScalar::Int(7))]
        );
        {
            let ns = namespace(&engine, MAIN_ROOT, BY_GROUP);
            let view = engine.volume().view(MAIN_ROOT).unwrap();
            assert!(view.projection_get(&ns, &old_key).unwrap().is_none());
        }

        // Changing only the covering value keeps the same public key and member entry.
        engine
            .write(
                id,
                &trait_id("test.members/Item"),
                "set_label",
                &canon(json!({ "label": "renamed" })),
            )
            .unwrap();
        assert_eq!(find(&engine, MAIN_ROOT, BY_GROUP, &[], id).unwrap(), moved);

        // Reopening keeps the companion usable without a rebuild step.
        drop(engine);
        let mut engine = vault.reopen();
        assert_eq!(find(&engine, MAIN_ROOT, BY_GROUP, &[], id).unwrap(), moved);
        assert!(has(&engine, BY_GROUP, &[], id));

        // Deleting the entity removes its companion entries too.
        engine.delete(id).unwrap();
        assert!(find(&engine, MAIN_ROOT, BY_GROUP, &[], id)
            .unwrap()
            .is_empty());
        assert!(!has(&engine, BY_GROUP, &[], id));
    }

    #[test]
    fn context_members_are_prefixed_by_context_and_context_rows_by_id() {
        let vault = Vault::new("context");
        let mut engine = vault.open();
        let a = item(&mut engine, "member-a", "g1", 1);
        let b = item(&mut engine, "member-b", "g1", 2);
        let k = context(&mut engine, "K");
        let l = context(&mut engine, "L");
        add_member(&mut engine, k, a);
        add_member(&mut engine, k, b);
        add_member(&mut engine, l, a);

        // A member can be in several contexts; the context key prefix picks one row.
        let all_a = find(&engine, MAIN_ROOT, MEMBERS, &[], a).unwrap();
        assert_eq!(all_a.len(), 2, "{all_a:?}");
        let in_k = find(&engine, MAIN_ROOT, MEMBERS, &[ref_part(k)], a).unwrap();
        assert_eq!(in_k.len(), 1, "{in_k:?}");
        assert_eq!(in_k[0].entity, k);
        assert_eq!(in_k[0].parts[0].scalar, KeyScalar::Ref(k));
        assert_eq!(in_k[0].parts[1].scalar, KeyScalar::Int(1));
        let in_l = find(&engine, MAIN_ROOT, MEMBERS, &[ref_part(l)], a).unwrap();
        assert_eq!(in_l.len(), 1, "{in_l:?}");
        assert_ne!(in_k, in_l);
        let in_k_b = find(&engine, MAIN_ROOT, MEMBERS, &[ref_part(k)], b).unwrap();
        assert_eq!(in_k_b.len(), 1, "{in_k_b:?}");
        assert_eq!(in_k_b[0].parts[1].scalar, KeyScalar::Int(2));
        assert!(has(&engine, MEMBERS, &[ref_part(k)], a));
        assert!(!has(&engine, MEMBERS, &[ref_part(k)], EntityId::new()));

        // `workspace/contexts` covers the context entity itself by top-level id.
        let contexts = find(&engine, MAIN_ROOT, CONTEXTS, &[], k).unwrap();
        assert_eq!(contexts.len(), 1, "{contexts:?}");
        assert_eq!(contexts[0].entity, k);
        assert_eq!(contexts[0].parts[0].scalar, KeyScalar::Text("K".into()));
        assert!(
            find(&engine, MAIN_ROOT, CONTEXTS, &[text_part("K")], k)
                .unwrap()
                .len()
                == 1
        );

        remove_member(&mut engine, k, a);
        assert!(find(&engine, MAIN_ROOT, MEMBERS, &[ref_part(k)], a)
            .unwrap()
            .is_empty());
        assert_eq!(
            find(&engine, MAIN_ROOT, MEMBERS, &[ref_part(l)], a)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn system_projections_use_entity_provenance_not_a_companion_tree() {
        let vault = Vault::new("system");
        let mut engine = vault.open();
        let target = item(&mut engine, "target", "g1", 1);
        let ctx = context(&mut engine, "K");
        add_member(&mut engine, ctx, target);
        let ns = sys_timeline_namespace();
        let view = engine.volume().view(MAIN_ROOT).unwrap();
        let timeline = locate(&view, &ns, &[], target).unwrap();
        assert_eq!(timeline.len(), 1, "{timeline:?}");
        assert!(view.projection_get(&ns, &timeline[0]).unwrap().is_some());
        assert!(contains(&view, &ns, &[], target).unwrap());
        assert!(!contains(&view, &ns, &[], EntityId::new()).unwrap());

        let backlinks_ns = sys_backlinks_namespace();
        let refs = locate(&view, &backlinks_ns, &[], ctx).unwrap();
        assert_eq!(refs.len(), 1, "{refs:?}");
        assert_eq!(refs[0].parts[0].scalar, KeyScalar::Text(target.to_string()));
        assert_eq!(refs[0].parts[1].scalar, KeyScalar::Text("members".into()));
        assert_eq!(
            locate(&view, &backlinks_ns, &[text_part(&target.to_string())], ctx).unwrap(),
            refs
        );
        assert!(
            locate(&view, &backlinks_ns, &[ref_part(target)], ctx)
                .unwrap()
                .len()
                == 1
        );
        assert!(locate(&view, &backlinks_ns, &[], target)
            .unwrap()
            .is_empty());
        drop(view);

        // Editing the entity changes its timeline key; the old key is no longer located.
        engine
            .write(
                target,
                &trait_id("test.members/Item"),
                "set_label",
                &canon(json!({ "label": "changed" })),
            )
            .unwrap();
        let view = engine.volume().view(MAIN_ROOT).unwrap();
        let moved = locate(&view, &ns, &[], target).unwrap();
        assert_eq!(moved.len(), 1);
        assert_ne!(moved[0], timeline[0]);
        assert!(view.projection_get(&ns, &timeline[0]).unwrap().is_none());
    }

    struct KeepOnly {
        keep: ProjNamespace,
    }

    impl ProjectionDriver for KeepOnly {
        fn namespaces(&self) -> BTreeSet<ProjNamespace> {
            BTreeSet::from([self.keep.clone()])
        }

        fn plan(&self, _world: &World<'_>) -> Result<Vec<synap_store::NamespaceWrite>, StoreError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn missing_companion_rebuilds_from_existing_public_rows_once() {
        let vault = Vault::new("rebuild");
        let mut engine = vault.open();
        let id = item(&mut engine, "alpha", "g1", 7);
        let public_ns = namespace(&engine, MAIN_ROOT, BY_GROUP);
        let companion_ns = companion(&public_ns);
        let expected = find(&engine, MAIN_ROOT, BY_GROUP, &[], id).unwrap();
        assert_eq!(expected.len(), 1);

        // Simulate an older root: public projection exists, private companion absent.
        let root = engine.volume().root(MAIN_ROOT).unwrap();
        engine
            .volume()
            .commit_with_driver(
                MAIN_ROOT,
                root,
                CommitBatch::default(),
                &KeepOnly {
                    keep: public_ns.clone(),
                },
            )
            .unwrap();
        {
            let view = engine.volume().view(MAIN_ROOT).unwrap();
            assert!(view.projection_exists(&public_ns).unwrap());
            assert!(!view.projection_exists(&companion_ns).unwrap());
            assert!(view
                .projection_get(&public_ns, &expected[0])
                .unwrap()
                .is_some());
        }

        // Opening the vault runs the one-time repair and attach pass for missing companions.
        drop(engine);
        let engine = vault.reopen();
        let view = engine.volume().view(MAIN_ROOT).unwrap();
        assert!(view.projection_exists(&public_ns).unwrap());
        assert!(view.projection_exists(&companion_ns).unwrap());
        assert_eq!(locate(&view, &public_ns, &[], id).unwrap(), expected);
        drop(view);
        let repaired = engine.volume().root(MAIN_ROOT).unwrap();
        drop(engine);
        let engine = vault.reopen();
        assert_eq!(
            engine.volume().root(MAIN_ROOT).unwrap(),
            repaired,
            "the repair must not repeat on the next open"
        );
    }

    #[test]
    fn pre_upgrade_draft_without_companion_errors_explicitly() {
        let vault = Vault::new("legacy-draft");
        let mut engine = vault.open();
        let public_ns = namespace(&engine, MAIN_ROOT, BY_GROUP);
        let draft = engine.open_draft().unwrap();
        let draft_root = Volume::draft_root_name(&draft);
        let id = engine
            .create_in_draft(
                &draft,
                &name("test.members/item@1"),
                &canon(json!({ "label": "draft", "group": "g1", "pos": 1 })),
            )
            .unwrap();
        let root = engine.volume().root(&draft_root).unwrap();
        engine
            .volume()
            .commit_with_driver(
                &draft_root,
                root,
                CommitBatch::default(),
                &KeepOnly {
                    keep: public_ns.clone(),
                },
            )
            .unwrap();
        let view = engine.volume().view(&draft_root).unwrap();
        assert!(view.projection_exists(&public_ns).unwrap());
        assert!(!view.projection_exists(&companion(&public_ns)).unwrap());
        let err = locate(&view, &public_ns, &[], id).unwrap_err();
        assert!(matches!(&err, EngineError::Draft(_)), "{err}");
    }
}
