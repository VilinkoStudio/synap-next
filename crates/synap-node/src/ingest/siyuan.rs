//! 只解释思源的容器、文档身份和版本等价规则。不解压到磁盘，不打开附件。

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde_json::Value;
use zip::ZipArchive;

use super::{fingerprint, Document, MAX_DOCUMENTS, MAX_DOC_BYTES, MAX_TOTAL_BYTES};
use crate::anyhow::Result;

const MAX_ZIP_ENTRIES: usize = 50_000;
const MAX_NODES: usize = 200_000;

pub(super) fn read(path: &Path) -> Result<Vec<Document>> {
    let mut zip = ZipArchive::new(File::open(path)?)
        .map_err(|_| "需要思源笔记本 ZIP；JSON 数组请指定 --id-field")?;
    if zip.len() > MAX_ZIP_ENTRIES {
        return Err("压缩包条目过多".into());
    }
    let mut root = None;
    let mut total = 0;
    let mut documents = Vec::new();
    let mut blocks = HashSet::new();
    let mut nodes = 0;
    for index in 0..zip.len() {
        let meta = zip.by_index_raw(index)?;
        let name = meta.name();
        if meta.is_symlink() || meta.enclosed_name().is_none() || name.contains(['\\', '\0', ':']) {
            return Err("压缩包路径不安全".into());
        }
        let (folder, relative) = name.split_once('/').ok_or("压缩包缺少根目录")?;
        if name
            .strip_suffix('/')
            .unwrap_or(name)
            .split('/')
            .any(|p| matches!(p, "" | "." | ".."))
        {
            return Err("压缩包路径不安全".into());
        }
        if root.get_or_insert_with(|| folder.to_owned()) != folder {
            return Err("压缩包根目录不唯一".into());
        }
        if meta.is_dir() || relative.starts_with("assets/") || relative.starts_with(".siyuan/") {
            continue;
        }
        let stem = relative.strip_suffix(".sy").ok_or("文档路径无效")?;
        if !stem.split('/').all(is_node_id) {
            return Err("文档标识无效".into());
        }
        if documents.len() >= MAX_DOCUMENTS || meta.size() > MAX_DOC_BYTES || meta.encrypted() {
            return Err("文档数量或大小超限，或文档已加密".into());
        }
        let relative = relative.to_owned();
        drop(meta);
        let mut raw = String::new();
        zip.by_index(index)?
            .take(MAX_DOC_BYTES + 1)
            .read_to_string(&mut raw)?;
        total += raw.len() as u64;
        if raw.len() as u64 > MAX_DOC_BYTES || total > MAX_TOTAL_BYTES {
            return Err("解压后的文档超过大小限制".into());
        }
        let tree = super::parse_document(&raw)?;
        let mut ids = relative.trim_end_matches(".sy").rsplit('/');
        let id = ids.next().expect("validated document path");
        if tree["Spec"] != "2" || tree["Type"] != "NodeDocument" || tree["ID"] != id {
            return Err("需要 Spec 2 的 NodeDocument，且 ID 必须和文件名一致".into());
        }
        visit(&tree, &mut blocks, &mut nodes)?;
        let parent_id = ids.next().map(str::to_owned);
        let mut normalized = tree.clone();
        strip_volatile(&mut normalized);
        documents.push(Document {
            external_id: id.to_owned(),
            fingerprint: fingerprint(parent_id.as_deref(), &mut normalized)?,
            parent_id,
            path: relative,
            raw,
            tree,
        });
    }
    // 父级的完整路径必须存在。先按层级排序，供写入端分批绑定本次所见的父版本。
    documents.sort_by(|a, b| a.path.len().cmp(&b.path.len()).then(a.path.cmp(&b.path)));
    let mut paths = HashSet::new();
    for doc in &documents {
        if let Some((parent, _)) = doc.path.rsplit_once('/') {
            if !paths.contains(parent) {
                return Err("缺少上级文档".into());
            }
        }
        paths.insert(doc.path.trim_end_matches(".sy"));
    }
    Ok(documents)
}

fn is_node_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 22
        && bytes[14] == b'-'
        && bytes[..14].iter().all(u8::is_ascii_digit)
        && bytes[15..].iter().all(u8::is_ascii_alphanumeric)
}

fn visit(node: &Value, blocks: &mut HashSet<String>, count: &mut usize) -> Result<()> {
    *count += 1;
    if *count > MAX_NODES {
        return Err("文档节点过多".into());
    }
    let object = node.as_object().ok_or("文档节点不是对象")?;
    if object.get("Properties").is_some_and(|v| !v.is_object()) {
        return Err("节点属性不是对象".into());
    }
    // 行内文字、标记等不一定是块，不能要求它们有独立 ID。
    if let Some(id) = object.get("ID") {
        let id = id
            .as_str()
            .filter(|s| is_node_id(s))
            .ok_or("节点标识无效")?;
        if node["Properties"]
            .get("id")
            .is_some_and(|given| given != id)
        {
            return Err("节点属性与标识不一致".into());
        }
        if !blocks.insert(id.to_owned()) {
            return Err("节点标识重复".into());
        }
    }
    if !node["Children"].is_null() {
        for child in node["Children"].as_array().ok_or("子节点不是数组")? {
            visit(child, blocks, count)?;
        }
    }
    Ok(())
}

// 只在判重副本里忽略原生节点的这两个界面/时钟属性，不碰扩展数据里的同名键。
fn strip_volatile(node: &mut Value) {
    if let Some(props) = node.get_mut("Properties").and_then(Value::as_object_mut) {
        props.remove("updated");
        props.remove("scroll");
    }
    if let Some(children) = node.get_mut("Children").and_then(Value::as_array_mut) {
        children.iter_mut().for_each(strip_volatile);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map};
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    const ROOT_DOC: &str = "20240101120000-sytest1";
    const CHILD_DOC: &str = "20240101120001-sytest2";
    const NESTED_NODE: &str = "20240101120002-sytest3";

    fn doc_json(id: &str, extra_props: &[(&str, Value)], children: Value) -> String {
        let mut props = Map::new();
        props.insert("id".into(), Value::String(id.into()));
        props.insert("title".into(), Value::String("Title".into()));
        for (key, value) in extra_props {
            props.insert((*key).into(), value.clone());
        }
        json!({
            "ID": id,
            "Spec": "2",
            "Type": "NodeDocument",
            "Properties": props,
            "Children": children,
        })
        .to_string()
    }

    fn paragraph(id: &str, text: &str, extra_props: &[(&str, Value)]) -> Value {
        let mut props = Map::new();
        props.insert("id".into(), Value::String(id.into()));
        for (key, value) in extra_props {
            props.insert((*key).into(), value.clone());
        }
        json!({
            "ID": id,
            "Type": "NodeParagraph",
            "Properties": props,
            "Children": [{
                "Type": "NodeText",
                "Properties": {"id":""},
                "Data": text,
            }],
        })
    }

    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn zip_path(dir: &tempfile::TempDir, files: &[(&str, &[u8])]) -> std::path::PathBuf {
        let path = dir.path().join("notebook.zip");
        write_zip(&path, files);
        path
    }

    #[test]
    fn rejects_invalid_id() {
        let dir = tempfile::tempdir().unwrap();
        let raw = doc_json("bad-id", &[], json!([]));
        let path = zip_path(&dir, &[("notebook/bad-id.sy", raw.as_bytes())]);
        assert!(read(&path).is_err());
    }

    #[test]
    fn rejects_duplicate_document_id() {
        let dir = tempfile::tempdir().unwrap();
        let raw = doc_json(ROOT_DOC, &[], json!([]));
        let nested = format!("notebook/{ROOT_DOC}/{ROOT_DOC}.sy");
        let path = zip_path(
            &dir,
            &[
                (&format!("notebook/{ROOT_DOC}.sy"), raw.as_bytes()),
                (nested.as_str(), raw.as_bytes()),
            ],
        );
        assert!(read(&path).is_err());
    }

    #[test]
    fn rejects_duplicate_node_id() {
        let dir = tempfile::tempdir().unwrap();
        let child = paragraph(CHILD_DOC, "hello", &[]);
        let raw = doc_json(ROOT_DOC, &[], json!([child.clone(), child]));
        let path = zip_path(
            &dir,
            &[(&format!("notebook/{ROOT_DOC}.sy"), raw.as_bytes())],
        );
        assert!(read(&path).is_err());
    }

    #[test]
    fn rejects_unsafe_path() {
        let dir = tempfile::tempdir().unwrap();
        let raw = doc_json(ROOT_DOC, &[], json!([]));
        let path = zip_path(
            &dir,
            &[(&format!("notebook/../{ROOT_DOC}.sy"), raw.as_bytes())],
        );
        assert!(read(&path).is_err());
    }

    #[test]
    fn rejects_orphan_document() {
        let dir = tempfile::tempdir().unwrap();
        let raw = doc_json(CHILD_DOC, &[], json!([]));
        let path = zip_path(
            &dir,
            &[(
                &format!("notebook/{ROOT_DOC}/{CHILD_DOC}.sy"),
                raw.as_bytes(),
            )],
        );
        assert!(read(&path).is_err());
    }

    #[test]
    fn rejects_symlink_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notebook.zip");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.add_symlink(
            format!("notebook/{ROOT_DOC}.sy"),
            "target",
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.finish().unwrap();
        assert!(read(&path).is_err());
    }

    #[test]
    fn keeps_raw_bytes_tree_and_parent_order() {
        let dir = tempfile::tempdir().unwrap();
        let parent = doc_json(ROOT_DOC, &[], json!([]));
        let child = doc_json(
            CHILD_DOC,
            &[],
            json!([paragraph(NESTED_NODE, "hello", &[])]),
        );
        let path = zip_path(
            &dir,
            &[
                (
                    &format!("notebook/{ROOT_DOC}/{CHILD_DOC}.sy"),
                    child.as_bytes(),
                ),
                (&format!("notebook/{ROOT_DOC}.sy"), parent.as_bytes()),
                ("notebook/assets/skip.png", b"not-an-image"),
            ],
        );
        let docs = read(&path).unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0].external_id, ROOT_DOC);
        assert_eq!(docs[1].external_id, CHILD_DOC);
        assert_eq!(docs[1].parent_id.as_deref(), Some(ROOT_DOC));
        assert_eq!(docs[0].raw, parent);
        assert_eq!(docs[1].raw, child);
        assert_eq!(docs[0].path, format!("{ROOT_DOC}.sy"));
        assert_eq!(docs[1].path, format!("{ROOT_DOC}/{CHILD_DOC}.sy"));
        assert_eq!(docs[1].tree, serde_json::from_str::<Value>(&child).unwrap());
    }

    #[test]
    fn fingerprint_ignores_nested_scroll_updated_and_repack() {
        let dir = tempfile::tempdir().unwrap();
        let first = doc_json(
            ROOT_DOC,
            &[
                ("scroll", Value::String("3".into())),
                ("updated", Value::String("20240101120000".into())),
            ],
            json!([paragraph(
                CHILD_DOC,
                "hello",
                &[
                    ("scroll", Value::String("12".into())),
                    ("updated", Value::String("20240101120001".into())),
                ],
            )]),
        );
        let second = doc_json(
            ROOT_DOC,
            &[
                ("updated", Value::String("20990101000000".into())),
                ("scroll", Value::String("0".into())),
            ],
            json!([paragraph(
                CHILD_DOC,
                "hello",
                &[
                    ("updated", Value::String("20990101000000".into())),
                    ("scroll", Value::String("99".into())),
                ],
            )]),
        );
        let path_a = zip_path(
            &dir,
            &[
                (&format!("notebook/{ROOT_DOC}.sy"), first.as_bytes()),
                ("notebook/assets/skip.png", b"not-an-image"),
            ],
        );
        let archive_a = read(&path_a).unwrap();

        let dir_b = tempfile::tempdir().unwrap();
        let path_b = dir_b.path().join("repack.zip");
        let file = File::create(&path_b).unwrap();
        let mut zip = ZipWriter::new(file);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(format!("other-root/{ROOT_DOC}.sy"), stored)
            .unwrap();
        zip.write_all(second.as_bytes()).unwrap();
        zip.start_file("other-root/.siyuan/conf.json", stored)
            .unwrap();
        zip.write_all(b"{}").unwrap();
        zip.finish().unwrap();
        let archive_b = read(&path_b).unwrap();

        assert_eq!(archive_a[0].fingerprint, archive_b[0].fingerprint);
        assert_ne!(archive_a[0].raw, archive_b[0].raw);
        assert_eq!(archive_a[0].tree["Properties"]["scroll"], "3");
    }

    #[test]
    fn fingerprint_changes_when_text_changes() {
        let dir = tempfile::tempdir().unwrap();
        let first = doc_json(ROOT_DOC, &[], json!([paragraph(CHILD_DOC, "hello", &[])]));
        let second = doc_json(ROOT_DOC, &[], json!([paragraph(CHILD_DOC, "changed", &[])]));
        let path_a = zip_path(
            &dir,
            &[(&format!("notebook/{ROOT_DOC}.sy"), first.as_bytes())],
        );
        let archive_a = read(&path_a).unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let path_b = zip_path(
            &dir_b,
            &[(&format!("notebook/{ROOT_DOC}.sy"), second.as_bytes())],
        );
        let archive_b = read(&path_b).unwrap();
        assert_ne!(archive_a[0].fingerprint, archive_b[0].fingerprint);
    }
}
