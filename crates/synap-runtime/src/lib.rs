//! synap-runtime：类型系统与 Luau 解释层。
//!
//! 这一层把插件源码里的 `trait / component / schema / impl` 声明变成 Rust 侧
//! 的实现表，并在 Luau 沙箱里执行作者写的纯函数：`construct`、`extract`
//! 与 Trait 写方法。payload 的分区编码、合并、投影与 Block 写入留给后续层。
//!
//! 每个插件一个 Lua 状态；跨插件调用只经过 [`synap_core::CanonicalValue`]。

#[cfg(test)]
mod compat_tests;
mod describe;
mod engine;
mod error;
mod fnid;
mod lua_value;
mod manifest;
#[cfg(feature = "measure")]
pub mod measure;
mod membership;
mod number;
mod plugin;
mod pool;
mod projection;
mod read;
mod registry;
mod resolve;
mod revision;
mod search;
mod syntax;
mod task;
mod text;
mod types;
mod typing;
mod view_validate;

pub use describe::AUTHORING_GUIDE;
pub use engine::{
    sys_backlinks_namespace, BatchOp, DraftApply, Engine, EngineError, Issue, Writing,
    WritingConflict, WritingPublish, WritingReceipt, BATCH_OP_LIMIT, MAX_BATCH_ENTITIES,
    SYS_BACKLINKS, SYS_TIMELINE,
};
pub use error::PluginError;
pub use fnid::FnId;
pub use manifest::{
    Aggregate, ComponentDef, ComponentRef, ConstructEntry, Declarations, ImplDef, MethodDef,
    ProjectionDef, SchemaDef, TraitDef, ViewDef, ViewDensity, ViewMatch, ViewSlot,
};
pub use plugin::{Interpreter, Limits, Plugin, HOST_API};
pub use pool::{Pool, PoolError};
pub use read::{
    read_group, read_group_at, QueryError, MAX_QUERIES_PER_GROUP, MAX_RESULT_BYTES,
    MAX_ROWS_PER_GROUP, MAX_WINDOW_ROWS,
};
pub use registry::{Definitions, ProjectionMeta, Registry, SELF_PARTITION};
pub use resolve::{
    overlay as overlay_definitions, registry_from_records as registry_from_definition_candidates,
    resolve as validate_definitions, RejectKind, Rejection, Resolution,
};
pub use revision::{DefKey, DefinitionRecord};
pub use search::{Passage, PassageId, SearchSnapshot};
pub use task::{Budget, Task, TaskOutcome};
pub use text::{from_json, to_json, ExportReport, ImportOptions, ImportPlan, ImportReport};
pub use types::{parse_trait, IntType, TypeSpec, VersionedName};
pub use typing::{Finding, Severity, SourceCheck, LUAU_VERSION};

/// 随运行时发行的标准库源码。它和第三方插件走同一条加载路径。
pub const STDLIB: &str = include_str!("../stdlib/std.lua");

/// 随运行时发行的全文搜索插件：片段、紧凑倒排与语料统计。
pub const SEARCH_PLUGIN: &str = include_str!("../stdlib/search.lua");

/// 搜索倒排的名字。它的定义指纹包含上游片段投影。
pub const SEARCH_PROJECTION: &str = "synap.search/terms";
