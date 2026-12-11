# 004 synap-core：共享原语与契约

`synap-core` 是整个 Workspace 的最底层，**零重度依赖**（不碰 `redb`、`mlua`、`tokio`、网络和 FFI）。它的唯一职责是定死全系统共用的数据结构、确定性编码规范和基础错误类型，防止上层各 Crate 发明同义词。概念解释见 [001 哲学](001-philosophy.md)。

## 1. 核心标识类型

全部采用 Newtype 包装，编译期杜绝混用：

* **`BlockHash([u8; 32])`**：BLAKE3 哈希，对 `Block` 的**规范化逻辑内容**计算得出。与压缩算法、加密密钥、随机 Nonce 完全无关。
* **`BlobHash([u8; 32])`**：大二进制内容块的 BLAKE3 哈希，仅在快照 Payload 中按值引用。
* **`EntityId([u8; 16])`**：实体全局唯一标识（UUIDv7，兼具时间局部性与无中心生成能力）。
* **`SchemaId(String)`**：Schema 的稳定名义身份，形如 `namespace/name`（如 `vilinko.todo/item`），跨版本不变。
* **`TraitId { name: String, major: u16 }`**：Trait 身份，如 `std/Checkable@1`；只有大版本参与身份；同一大版本内的修订须向后兼容，由 runtime 校验（见 006 §6.1）。
* **`NodeHash([u8; 32])`**：状态树节点的哈希。除块集合树外，用库密钥派生的带密钥 BLAKE3 计算（与 `SyncId` 同理），不持有密钥的一方无法拿猜测的内容去比对。一棵树由它的根节点的 `NodeHash` 表示（见 005 §2）。
* **`Hlc`**：混合逻辑时钟 `{ physical_ms: u64, logical: u16, node_id: u32 }`，实现 `Ord`，用于跨端偏序收敛与 LWW 决断。
* **`SyncId([u8; 32])`**：块在同步层的对外身份，`SyncId = BLAKE3_keyed(sync_key, BlockHash)`，`sync_key` 由库密钥派生。同一个库的所有设备对同一块算出同一个 `SyncId`，而不持有密钥的一方无法从它反推 `BlockHash`，也无法用猜测的明文去比对。
* **`ProjNamespace`**：`{ proj_id: String, def_hash: [u8; 32] }`，投影的完整物理身份，定义哈希涵盖算子定义、所依赖的 Trait 与相关 Impl 各自的修订，以及 Host API 版本。

## 2. 逻辑 Block 与物理帧分离

为了保证 `BlockHash` 的跨端一致性，在 `core` 层严格区分**参与哈希的逻辑块**与**落盘/传输的物理帧**：

```rust
pub struct BlockHeader {
    /// 块格式版本。规范化编码按版本冻结，引擎永远能读所有历史版本，
    /// 从不改写旧块；无作者的块编码为 1，带作者的块编码为 2（见 005 §5）
    pub format: u16,
    pub entity_id: EntityId,
    /// 本 Entity 的祖先哈希；规范化编码前必须按字典序排序去重
    pub parents: Vec<BlockHash>,
    /// 稳定名义身份；同一 Entity 的所有块必须一致（store 落盘校验）
    pub schema_id: SchemaId,
    /// 这条 Schema 定义的内容哈希（SchemaVersion，见 006 §6.1）。
    /// 版本落在每条定义上，不落在插件上；只由定义内容决定，
    /// 两台设备各自安装同一份定义得到同一个值。
    /// 定义本身也以块进库（schema_id 为 `sys/definition`），此时本字段全零
    pub schema_version: BlockHash,
    pub hlc: Hlc,
    /// 写入设备的公钥。格式 2 在原有布局末尾追加这 32 字节，参与哈希。
    pub author: Option<[u8; 32]>,
    pub is_tombstone: bool,
}

pub struct Block {
    pub header: BlockHeader,
    /// v1 为自包含逻辑快照，按组件分区的 CanonicalValue 编码，
    /// 每个分区带自己的定义版本（扩展组件的分区由扩展插件定义）；
    /// store 不解读，runtime 据 schema 解码
    pub payload: Vec<u8>,
}

```

* **逻辑哈希计算：** `BlockHash = BLAKE3(canonical_encode(Block))`。
* **迁移块确定性：** 插件升级时 runtime 写入的迁移块，内容只由父块与新版本决定，`hlc` 取父块中的最大值、不读本机时钟，因此多台设备迁移同一实体得到同一个 `BlockHash`（见 006 §6.3）。
* **物理帧元数据（`codec_flags`、`nonce`、AEAD tag）：** 归 `synap-store` 的物理管道管理，不进入 `BlockHeader`，因此更换压缩级别或重新加密绝不会改变 `BlockHash`。

## 3. 确定性编码规范（硬约束）

以下三处必须满足**绝对确定性**（相同语义永远产出完全一致的字节序列）：

1. **`Block` 规范化编码：** `parents` 排序，采用确定性编码（如 RFC 8949 Deterministic CBOR 或固定二进制布局），保证不同设备对同一逻辑块算出完全相同的 `BlockHash`。
2. **`CanonicalValue`（Payload 与 Trait 输出值编码）：** Lua table 遍历顺序不保证一致，Payload 与进入计算图的 Trait 输出都必须统一转为规范化有序结构，否则 `BlockHash`、早停（Early Cutoff）和 `Delta` 撤销（`-1`）会失效。值类型集合封闭：`null / bool / int / float / string / bytes / list / map（键有序）/ ref(EntityId) / blob(BlobHash) / hlc`。其中 **`ref` 是内核唯一认识的语义类型**，`sys/backlinks` 据此建反向索引。
3. **有序 Key 编码（`KeyCodec`）：** 供 `BTreeMap` 和状态树共用的保序字节编码（大端整数、带转义分隔符的字符串拼接、反码降序等），保证前缀扫描、范围查询和排序分页的字节序与逻辑序严格一致。
4. **状态树的形状只由内容决定：** 状态树用 Merkle Search Tree，每个键落在第几层由键的哈希决定，节点内条目按 `KeyCodec` 排序、编码确定。同一组条目，无论以什么顺序写入，都必须得到同一个根；否则跨设备比较块集合、草稿的差异都会失效。算法与节点编码放在本 crate，盲中继不打开库也要用它。

## 4. 计算图与冲突原语

* **`Delta<K, V>`**：`{ key: K, value: V, weight: i8 }`，权重仅取 `+1`（新增）或 `-1`（撤销）。更新永远拆成一对 `(k, old, -1)` 与 `(k, new, +1)`。
* **`ConflictRecord`**：统一的冲突记录。单实体合并失败时 `participants` 只有该实体、`path` 指向出问题的组件字段（如 `note.body`）；跨实体约束破坏时 `participants` 为多个实体、`path` 为空：
`{ id, kind, participants: Vec<EntityId>, path: Option<FieldPath>, involved_heads: Vec<BlockHash>, detector_version, status }`。
* **`CoreError`**：统一底层错误枚举（校验失败、编码损坏、哈希不匹配、Schema 身份不一致、插件不可信、存储事务失败等），上层按需包装。
