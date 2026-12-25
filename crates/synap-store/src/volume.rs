//! 卷文件。头部固定占前 4096 字节，落在页加密之外。
//!
//! 把主密钥从调用方保管改成明文写入时，头部会变长，但不会挪动后面的页槽。
//! 逻辑长度记在这 4096 字节的末尾 8 字节。`redb` 看见的长度是逻辑长度，
//! 每一页再密封进后面的槽。

use redb::{ReadableDatabase, ReadableTable, ReadableTableMetadata};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use zeroize::Zeroize;

use crate::backend::SealedBackend;
use crate::crypto::{
    CryptoError, CryptoHeader, DeviceId, FrameCodec, MasterCustody, MasterKey, Session,
    WrappedSecret,
};
use crate::error::StoreError;
use crate::nodes::Sealing;
use crate::tables::{BLOCKS, DRAFTS, LAYOUT_KEY, LAYOUT_VERSION, META, NODES, ROOTS, SYNC_IDS};

/// 和 `redb` 默认页长一致。改这一刀时两边要一起改。
pub(crate) const CHUNK: usize = 4096;
/// 格式 2 使用 nonce 24 + 页 4096 + Poly1305 标签 16。
pub(crate) const SLOT: usize = 24 + CHUNK + 16;
pub(crate) fn slot_size(format: u8) -> usize {
    if format == 1 {
        SLOT - 12
    } else {
        SLOT
    }
}
/// 卷头保留区。页槽从这里之后开始，嵌入主密钥也不会把它们往后挤。
pub(crate) const HEADER_REGION: usize = CHUNK;
pub(crate) const LOGICAL_LEN_OFFSET: usize = HEADER_REGION - 8;

const MAGIC: &[u8; 8] = b"SYNAPVOL";
const FORMAT_VERSION: u8 = 2;
const CRYPTO_OFFSET: usize = 13;

pub(crate) struct State {
    pub(crate) file: File,
    pub(crate) logical_len: u64,
    pub(crate) format: u8,
}

pub(crate) struct VolumeFile {
    _lock_file: File,
    inner: Mutex<State>,
}

impl VolumeFile {
    pub(crate) fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>, StoreError> {
        self.inner.lock().map_err(|_| StoreError::Poison)
    }
}

/// 打开之后的卷。页已经由派生页密钥密封，帧用 [`Volume::frame_codec`]。
pub struct Volume {
    db: redb::Database,
    file: Arc<VolumeFile>,
    header: Mutex<CryptoHeader>,
    session: Session,
    path: PathBuf,
    pub(crate) coord: Arc<crate::round::LoopState>,
}

/// [`Volume::create`] 的结果。`External` 时卷头里没有主密钥，调用方必须留下它。
pub struct CreatedVolume {
    /// 已经建好六张空表的卷。
    pub volume: Volume,
    /// 刚生成的主密钥。`Embedded` 时卷头里还有一份明文。
    pub master: MasterKey,
}

impl Volume {
    /// 新建卷文件。两种存放方式都会把主密钥交还调用方。
    ///
    /// 路径上已有东西时原样留着：`create_new` 失败直接返回。只有本次确实建出来的
    /// 文件才会在收尾失败时回收。要把建库判断和创建放在同一边界时，先
    /// [`VolumeLock::try_acquire`]，再调 [`Volume::create_with_lock`]。
    pub fn create(path: &Path, custody: MasterCustody) -> Result<CreatedVolume, StoreError> {
        Self::create_with_lock(path, custody, VolumeLock::try_acquire(path)?)
    }

    /// 在已取得的卷锁内新建卷。锁跟着卷一起释放。
    pub fn create_with_lock(
        path: &Path,
        custody: MasterCustody,
        lock: VolumeLock,
    ) -> Result<CreatedVolume, StoreError> {
        let guard = lock.into_file();
        // 先复制出第二个句柄再动任何东西；失败时还没创建文件，无需回收。
        let shared_lock = guard.try_clone()?;
        let created = CryptoHeader::create(custody);
        let session = created.header.unlock(&created.master)?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        match finish(file, created.header, session, path, shared_lock) {
            Ok(volume) => Ok(CreatedVolume {
                volume,
                master: created.master,
            }),
            Err(err) => {
                // 这个文件是本次 `create_new` 建出来的；回收时仍握着卷锁。
                let _ = std::fs::remove_file(path);
                drop(guard);
                Err(err)
            }
        }
    }

    /// 打开已有的卷。主密钥明文在卷头里时，`master` 可以是 `None`。
    pub fn open(path: &Path, master: Option<&MasterKey>) -> Result<Self, StoreError> {
        Self::open_with_lock(path, master, VolumeLock::try_acquire(path)?)
    }

    /// 在已取得的卷锁内打开卷。锁跟着卷一起释放。
    pub fn open_with_lock(
        path: &Path,
        master: Option<&MasterKey>,
        lock: VolumeLock,
    ) -> Result<Self, StoreError> {
        let lock_file = lock.into_file();
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        let mut region = vec![0u8; HEADER_REGION];
        file.read_exact(&mut region)?;
        let parsed = parse_region(&region);
        region.zeroize();
        let (header, logical_len, format) = parsed?;
        let session = match (header.custody(), master) {
            (MasterCustody::Embedded, None) => header.unlock_embedded()?,
            (_, Some(master)) => header.unlock(master)?,
            (MasterCustody::External, None) => {
                return Err(CryptoError::CustodyMismatch.into());
            }
        };
        let shared = Arc::new(VolumeFile {
            _lock_file: lock_file,
            inner: Mutex::new(State {
                file,
                logical_len,
                format,
            }),
        });
        let db = open_database(&shared, &session)?;
        ensure_tables(&db)?;
        let volume = Self {
            db,
            file: shared,
            header: Mutex::new(header),
            session,
            path: path.to_path_buf(),
            coord: Arc::new(crate::round::LoopState::new()),
        };
        Ok(volume)
    }

    /// Read public protection metadata without opening the database.
    pub fn read_header(path: &Path) -> Result<CryptoHeader, StoreError> {
        let mut file = File::open(path)?;
        let mut region = zeroize::Zeroizing::new(vec![0; HEADER_REGION]);
        file.read_exact(&mut region)?;
        Ok(parse_region(&region)?.0)
    }

    /// Obtain the embedded master while preparing external protection.
    pub fn embedded_master(&self) -> Result<MasterKey, StoreError> {
        Ok(self
            .header
            .lock()
            .map_err(|_| StoreError::Poison)?
            .embedded_master()?)
    }

    /// Authenticate a recovered key against the currently opened volume.
    pub fn verify_master(&self, master: &MasterKey) -> Result<(), StoreError> {
        self.header
            .lock()
            .map_err(|_| StoreError::Poison)?
            .unlock(master)?;
        Ok(())
    }

    /// Authenticate every stored page before accepting a backup.
    pub fn verify_pages(&self) -> Result<(), StoreError> {
        let mut state = self.file.lock()?;
        let size = slot_size(state.format);
        let count = state.logical_len.div_ceil(CHUNK as u64);
        let expected_len = count
            .checked_mul(size as u64)
            .and_then(|bytes| bytes.checked_add(HEADER_REGION as u64))
            .ok_or(StoreError::CorruptVolume)?;
        let physical_len = state.file.metadata()?.len();
        if physical_len < HEADER_REGION as u64
            || physical_len > expected_len
            || !(physical_len - HEADER_REGION as u64).is_multiple_of(size as u64)
        {
            return Err(StoreError::CorruptVolume);
        }
        state.file.seek(SeekFrom::Start(HEADER_REGION as u64))?;
        let pages = self.session.page_codec();
        // redb can reserve logical capacity without writing trailing zero pages.
        let stored_count = (physical_len - HEADER_REGION as u64) / size as u64;
        for index in 0..stored_count {
            let mut slot = vec![0; size];
            state.file.read_exact(&mut slot)?;
            let plain = if state.format == 1 {
                pages.open_legacy(index, &slot)?
            } else {
                pages.open(index, &slot)?
            };
            drop(zeroize::Zeroizing::new(plain));
        }
        Ok(())
    }

    /// Copy a closed backup without opening or modifying its database.
    pub fn copy_closed(source: &Path, destination: &Path) -> Result<(), StoreError> {
        let _guard = lock_volume(source)?;
        let mut input = File::open(source)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(destination)?;
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        Ok(())
    }

    /// Copy a consistent encrypted volume while the caller serializes engine jobs.
    pub fn backup_to(&self, destination: &Path) -> Result<(), StoreError> {
        let mut state = self.file.lock()?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut out = options.open(destination)?;
        state.file.sync_all()?;
        state.file.seek(SeekFrom::Start(0))?;
        std::io::copy(&mut state.file, &mut out)?;
        out.sync_all()?;
        Ok(())
    }

    /// 主密钥目前放在哪。
    pub fn custody(&self) -> Result<MasterCustody, StoreError> {
        Ok(self
            .header
            .lock()
            .map_err(|_| StoreError::Poison)?
            .custody())
    }

    /// 把主密钥明文写入卷头。页槽不用重写。
    pub fn embed_master(&self, master: &MasterKey) -> Result<(), StoreError> {
        let mut header = self.header.lock().map_err(|_| StoreError::Poison)?;
        header.embed_master(master)?;
        if let Err(err) = self.persist_header(&header) {
            let _ = header.extract_master();
            return Err(err);
        }
        Ok(())
    }

    /// 从卷头取出明文主密钥。页槽不用重写。
    pub fn extract_master(&self) -> Result<MasterKey, StoreError> {
        let mut header = self.header.lock().map_err(|_| StoreError::Poison)?;
        let master = header.extract_master()?;
        if let Err(err) = self.persist_header(&header) {
            let _ = header.embed_master(&master);
            return Err(err);
        }
        Ok(master)
    }

    /// 本机设备号。配对时交给对端。
    pub fn device_id(&self) -> DeviceId {
        self.session.device_id()
    }

    /// 由本机设备种子派生的池存储密钥，不随内容密钥变化。
    pub fn pool_storage_key(&self) -> zeroize::Zeroizing<[u8; 32]> {
        self.session.pool_storage_key()
    }

    /// 用认证 HPKE 把当前内容密钥封给 `peer`，`context` 作为认证数据。
    pub fn seal_pool_key(&self, peer: &DeviceId, context: &[u8]) -> Result<Vec<u8>, StoreError> {
        Ok(self.session.seal_pool_key(peer, context)?)
    }

    /// 把内容密钥包给 `peer`。对端用它换成和本卷相同的库密钥。
    pub fn export_content_key(&self, peer: &DeviceId) -> Result<WrappedSecret, StoreError> {
        let shared = self.session.agree(peer)?;
        Ok(self.session.export_content_key(&shared)?)
    }

    /// 装上对端送来的内容密钥。页密钥仍由本机主密钥派生。
    ///
    /// 只能在还没有任何块的卷上做：块帧、树节点、同步身份都由内容密钥决定，
    /// 换钥匙就等于换一个库。新设备配对时卷本来就是空的（008 §3）。
    pub fn install_content_key(
        &mut self,
        master: &MasterKey,
        peer: &DeviceId,
        exported: &WrappedSecret,
    ) -> Result<(), StoreError> {
        self.ensure_empty()?;
        let shared = self.session.agree(peer)?;
        self.install_key(master, |header| {
            header.install_content_key(master, &shared, exported)
        })
    }

    /// 装上对端用认证 HPKE 封来的内容密钥。卷必须还没有任何块。
    pub fn install_pool_key(
        &mut self,
        master: &MasterKey,
        peer: &DeviceId,
        context: &[u8],
        sealed: &[u8],
    ) -> Result<(), StoreError> {
        self.ensure_empty()?;
        self.install_key(master, |header| {
            header.install_pool_key(master, peer, context, sealed)
        })
    }

    fn ensure_empty(&self) -> Result<(), StoreError> {
        if !self
            .database()
            .begin_read()?
            .open_table(BLOCKS)?
            .is_empty()?
        {
            return Err(StoreError::NotEmpty);
        }
        Ok(())
    }

    fn install_key<F>(&mut self, master: &MasterKey, install: F) -> Result<(), StoreError>
    where
        F: FnOnce(&mut CryptoHeader) -> Result<(), CryptoError>,
    {
        let mut header = self.header.lock().map_err(|_| StoreError::Poison)?;
        let backup = header.to_bytes()?;
        let installed = install(&mut header)
            .map_err(StoreError::from)
            .and_then(|()| Ok(header.unlock(master)?))
            .and_then(|session| {
                self.persist_header(&header)?;
                Ok(session)
            });
        match installed {
            Ok(session) => {
                drop(header);
                self.session = session;
                Ok(())
            }
            Err(err) => {
                restore_header(&mut header, &backup);
                Err(err)
            }
        }
    }

    /// 除 `blockset` 外那几棵树的节点怎么存：内容密钥加密，节点密钥做带密钥哈希。
    pub(crate) fn sealing(&self) -> Sealing {
        Sealing::Sealed {
            codec: self.frame_codec(),
            key: self.session.node_key(),
        }
    }

    /// 帧编码器。压缩走 `zrip`，再套内容密钥。
    pub fn frame_codec(&self) -> FrameCodec {
        self.session.frame_codec()
    }

    pub(crate) fn sync_key(&self) -> [u8; 32] {
        self.session.sync_key()
    }

    /// 已经按页密封的数据库。表定义是 [`BLOCKS`] 这些常量。
    pub fn database(&self) -> &redb::Database {
        &self.db
    }

    /// 卷文件在磁盘上占用的字节数，含卷头和密封页槽。
    ///
    /// 这是打开中的卷自己的长度，不是库目录合计，也不含备份副本。
    pub fn volume_bytes(&self) -> Result<u64, StoreError> {
        Ok(self.storage_lengths()?.0)
    }

    /// 卷文件的两个长度：磁盘上实际占用的字节，以及逻辑页字节。
    /// 只给本 crate 的空间报告用；物理长度可能因已丢弃的尾部槽更大。
    pub(crate) fn storage_lengths(&self) -> Result<(u64, u64), StoreError> {
        let state = self.file.lock()?;
        Ok((state.file.metadata()?.len(), state.logical_len))
    }

    /// 离线整理：把仍在使用的页挪到文件前部，并截断尾部空闲槽。
    ///
    /// 只在独占打开、没有事务进行时调用。返回是否真的改动了文件；
    /// 没有可整理的空间时为 `false`。
    pub fn compact(&mut self) -> Result<bool, StoreError> {
        self.db
            .compact(redb::CompactionMode::Maximum)
            .map_err(|err| StoreError::Database(err.into()))
    }

    fn persist_header(&self, header: &CryptoHeader) -> Result<(), StoreError> {
        // Publish a complete replacement: interrupted writes never tear the only header.
        let bytes = zeroize::Zeroizing::new(header.to_bytes()?);
        let parent = self.path.parent().ok_or(StoreError::CorruptVolume)?;
        let mut replacement = tempfile::NamedTempFile::new_in(parent)?;
        let mut state = self.file.lock()?;
        state.file.seek(SeekFrom::Start(0))?;
        std::io::copy(&mut state.file, replacement.as_file_mut())?;
        if state.format == 1 {
            replacement.as_file_mut().set_len(HEADER_REGION as u64)?;
            state.file.seek(SeekFrom::Start(HEADER_REGION as u64))?;
            replacement
                .as_file_mut()
                .seek(SeekFrom::Start(HEADER_REGION as u64))?;
            let pages = self.session.page_codec();
            let count = state.logical_len.div_ceil(CHUNK as u64);
            for index in 0..count {
                let mut slot = vec![0; slot_size(1)];
                state.file.read_exact(&mut slot)?;
                let plain = zeroize::Zeroizing::new(pages.open_legacy(index, &slot)?);
                replacement
                    .as_file_mut()
                    .write_all(&pages.seal(index, &plain)?)?;
            }
        }
        write_region(replacement.as_file_mut(), &bytes, state.logical_len)?;
        replacement.as_file().sync_all()?;
        let file = replacement.persist(&self.path).map_err(|e| e.error)?;
        state.file = file;
        state.format = FORMAT_VERSION;
        // The rename is committed. Never roll back the in-memory header after this point.
        #[cfg(unix)]
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

/// 卷文件的排他边界：建库判断、创建、打开都先取得它。
///
/// 取得的守卫要交给 [`Volume::create_with_lock`] / [`Volume::open_with_lock`]，
/// 让同一个进程不会对同一路径重复加锁。持有期间其他进程或线程的
/// [`VolumeLock::try_acquire`] 立即失败，而不是等到一半才发现路径已被占用。
pub struct VolumeLock {
    file: File,
}

impl VolumeLock {
    /// 尝试取得排他锁；已被其他进程或线程持有时立即失败。
    pub fn try_acquire(path: &Path) -> Result<Self, StoreError> {
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(lock_path)?;
        file.try_lock()
            .map_err(|e| StoreError::Io(std::io::Error::other(e.to_string())))?;
        Ok(Self { file })
    }

    fn into_file(self) -> File {
        self.file
    }
}

fn lock_volume(path: &Path) -> Result<File, StoreError> {
    Ok(VolumeLock::try_acquire(path)?.into_file())
}

fn finish(
    file: File,
    header: CryptoHeader,
    session: Session,
    path: &Path,
    lock_file: File,
) -> Result<Volume, StoreError> {
    let mut bytes = header.to_bytes()?;
    let shared = Arc::new(VolumeFile {
        _lock_file: lock_file,
        inner: Mutex::new(State {
            file,
            logical_len: 0,
            format: FORMAT_VERSION,
        }),
    });
    let written = (|| -> Result<(), StoreError> {
        let mut state = shared.lock()?;
        write_region(&mut state.file, &bytes, 0)?;
        state.file.sync_all()?;
        Ok(())
    })();
    bytes.zeroize();
    written?;
    let db = open_database(&shared, &session)?;
    ensure_tables(&db)?;
    let volume = Volume {
        db,
        file: shared,
        header: Mutex::new(header),
        session,
        path: path.to_path_buf(),
        coord: Arc::new(crate::round::LoopState::new()),
    };
    Ok(volume)
}

fn restore_header(header: &mut CryptoHeader, backup: &[u8]) {
    if let Ok(restored) = CryptoHeader::from_bytes(backup) {
        *header = restored;
    }
}

fn open_database(file: &Arc<VolumeFile>, session: &Session) -> Result<redb::Database, StoreError> {
    let backend = SealedBackend::new(Arc::clone(file), session.page_codec());
    // 默认页长是 4096，和 [`CHUNK`] 相同。`set_page_size` 不在 redb 的正式接口里。
    Ok(redb::Database::builder().create_with_backend(backend)?)
}

fn ensure_tables(db: &redb::Database) -> Result<(), StoreError> {
    // 表已经在时不要再提交。空提交会重写页槽，嵌入主密钥前后的页就对不上。
    const NAMES: [&str; 6] = ["blocks", "nodes", "roots", "drafts", "sync_ids", "meta"];
    const OLD: [&str; 3] = ["local_seq", "entity_heads", "projections"];
    let mut found = [false; NAMES.len()];
    let mut saw_old = false;
    {
        let txn = db.begin_read()?;
        for handle in txn.list_tables()? {
            let name = redb::TableHandle::name(&handle);
            for (index, expected) in NAMES.iter().enumerate() {
                if name == *expected {
                    found[index] = true;
                }
            }
            if OLD.contains(&name) {
                saw_old = true;
            }
        }
        if saw_old {
            return Err(StoreError::LayoutMismatch(0));
        }
        if found.iter().all(|present| *present) {
            let meta = txn.open_table(META)?;
            let version = meta.get(LAYOUT_KEY)?.map(|guard| guard.value().to_vec());
            let want = LAYOUT_VERSION.to_le_bytes();
            if version.as_deref() == Some(want.as_slice()) {
                return Ok(());
            }
            let stored = version
                .as_deref()
                .and_then(|bytes| bytes.try_into().ok())
                .map(u32::from_le_bytes)
                .unwrap_or(0);
            return Err(StoreError::LayoutMismatch(stored));
        }
        if found.iter().any(|present| *present) {
            return Err(StoreError::CorruptValue);
        }
    }
    let txn = db.begin_write()?;
    {
        let _blocks = txn.open_table(BLOCKS)?;
        let _nodes = txn.open_table(NODES)?;
        let _roots = txn.open_table(ROOTS)?;
        let _drafts = txn.open_table(DRAFTS)?;
        let _sync_ids = txn.open_table(SYNC_IDS)?;
        let mut meta = txn.open_table(META)?;
        meta.insert(LAYOUT_KEY, LAYOUT_VERSION.to_le_bytes().as_slice())?;
    }
    txn.commit()?;
    Ok(())
}

pub(crate) fn store_logical_len(file: &mut File, logical_len: u64) -> Result<(), StoreError> {
    file.seek(SeekFrom::Start(LOGICAL_LEN_OFFSET as u64))?;
    file.write_all(&logical_len.to_le_bytes())?;
    Ok(())
}

fn write_region(file: &mut File, crypto: &[u8], logical_len: u64) -> Result<(), StoreError> {
    if crypto.len() > LOGICAL_LEN_OFFSET - CRYPTO_OFFSET {
        return Err(StoreError::CorruptVolume);
    }
    let mut region = vec![0u8; HEADER_REGION];
    region[..MAGIC.len()].copy_from_slice(MAGIC);
    region[MAGIC.len()] = FORMAT_VERSION;
    let len = u32::try_from(crypto.len()).map_err(|_| StoreError::CorruptVolume)?;
    region[9..CRYPTO_OFFSET].copy_from_slice(&len.to_le_bytes());
    region[CRYPTO_OFFSET..CRYPTO_OFFSET + crypto.len()].copy_from_slice(crypto);
    region[LOGICAL_LEN_OFFSET..].copy_from_slice(&logical_len.to_le_bytes());
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&region)?;
    region.zeroize();
    Ok(())
}

fn parse_region(region: &[u8]) -> Result<(CryptoHeader, u64, u8), StoreError> {
    if region.len() != HEADER_REGION || region[..MAGIC.len()] != MAGIC[..] {
        return Err(StoreError::CorruptVolume);
    }
    if !matches!(region[MAGIC.len()], 1 | 2) {
        return Err(CryptoError::UnsupportedVersion.into());
    }
    let crypto_len = u32::from_le_bytes(
        region[9..CRYPTO_OFFSET]
            .try_into()
            .expect("crypto length is 4 bytes"),
    ) as usize;
    let crypto_end = CRYPTO_OFFSET
        .checked_add(crypto_len)
        .ok_or(StoreError::CorruptVolume)?;
    if crypto_end > LOGICAL_LEN_OFFSET {
        return Err(StoreError::CorruptVolume);
    }
    let header = CryptoHeader::from_bytes(&region[CRYPTO_OFFSET..crypto_end])?;
    let logical_len = u64::from_le_bytes(
        region[LOGICAL_LEN_OFFSET..]
            .try_into()
            .expect("logical length is 8 bytes"),
    );
    Ok((header, logical_len, region[MAGIC.len()]))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use redb::{ReadableDatabase, ReadableTable};

    use crate::crypto::{CryptoError, FrameKind, MasterCustody, MasterKey};
    use crate::error::StoreError;
    use crate::tables::META;

    use super::{Volume, HEADER_REGION};

    const MARKER: &[u8] = b"synap-volume-marker";

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let mut path = std::env::temp_dir();
            path.push(format!(
                "synap-vol-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            Self { path }
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn write_meta(volume: &Volume, key: &[u8], value: &[u8]) {
        let txn = volume.db.begin_write().unwrap();
        {
            let mut table = txn.open_table(META).unwrap();
            table.insert(key, value).unwrap();
        }
        txn.commit().unwrap();
    }

    fn read_meta(volume: &Volume, key: &[u8]) -> Vec<u8> {
        let txn = volume.db.begin_read().unwrap();
        let table = txn.open_table(META).unwrap();
        let value = table.get(key).unwrap().unwrap().value().to_vec();
        value
    }

    fn slots(path: &Path) -> Vec<u8> {
        let raw = std::fs::read(path).unwrap();
        raw[HEADER_REGION..].to_vec()
    }

    #[test]
    fn legacy_volume_is_readable_and_upgrades_atomically_when_protected() {
        let file = TempFile::new();
        let created = Volume::create(&file.path, MasterCustody::Embedded).unwrap();
        write_meta(&created.volume, b"k", MARKER);
        let master = created.master.clone();
        let pages = created.volume.session.page_codec();
        drop(created.volume);
        // Construct a v1 fixture using the previous on-disk page encoding.
        let current = std::fs::read(&file.path).unwrap();
        let mut legacy = current[..HEADER_REGION].to_vec();
        legacy[8] = 1;
        for (index, slot) in current[HEADER_REGION..].chunks(super::SLOT).enumerate() {
            let plain = pages.open(index as u64, slot).unwrap();
            legacy.extend_from_slice(&pages.seal_legacy(index as u64, &plain).unwrap());
        }
        std::fs::write(&file.path, legacy).unwrap();
        let volume = Volume::open(&file.path, None).unwrap();
        assert_eq!(read_meta(&volume, b"k"), MARKER);
        write_meta(&volume, b"second", b"survives");
        volume.extract_master().unwrap();
        assert_eq!(std::fs::read(&file.path).unwrap()[8], 2);
        assert_eq!(read_meta(&volume, b"second"), b"survives");
        volume.verify_pages().unwrap();
        drop(volume);
        assert!(Volume::open(&file.path, None).is_err());
        let reopened = Volume::open(&file.path, Some(&master)).unwrap();
        assert_eq!(read_meta(&reopened, b"k"), MARKER);
        assert_eq!(read_meta(&reopened, b"second"), b"survives");
    }

    #[test]
    fn embedded_roundtrip_and_a_torn_page_fails() {
        let file = TempFile::new();
        let created = Volume::create(&file.path, MasterCustody::Embedded).unwrap();
        assert_eq!(created.volume.custody().unwrap(), MasterCustody::Embedded);
        let frame = created
            .volume
            .frame_codec()
            .seal(FrameKind::Block, b"frame-body")
            .unwrap();
        assert_eq!(frame[0], 0x25);
        let opened = created.volume.frame_codec().open(&frame).unwrap();
        assert_eq!(opened.plaintext, b"frame-body");
        write_meta(&created.volume, b"k", MARKER);
        let master = created.master;
        drop(created.volume);

        assert!(matches!(
            Volume::open(&file.path, Some(&MasterKey::generate())),
            Err(StoreError::Crypto(CryptoError::Unwrap))
        ));
        let volume = Volume::open(&file.path, None).unwrap();
        assert_eq!(read_meta(&volume, b"k"), MARKER);
        let raw = std::fs::read(&file.path).unwrap();
        assert!(!raw.windows(MARKER.len()).any(|window| window == MARKER));
        assert!(matches!(
            volume.embed_master(&master),
            Err(StoreError::Crypto(CryptoError::CustodyMismatch))
        ));
        drop(volume);

        flip_slot(&file.path);
        assert!(Volume::open(&file.path, None).is_err());
    }

    #[test]
    fn moving_the_master_does_not_rewrite_pages() {
        let file = TempFile::new();
        let created = Volume::create(&file.path, MasterCustody::External).unwrap();
        assert!(Volume::open(&file.path, None).is_err());
        assert!(matches!(
            Volume::read_header(&file.path).unwrap().unlock_embedded(),
            Err(CryptoError::CustodyMismatch)
        ));
        write_meta(&created.volume, b"k", MARKER);
        let before = slots(&file.path);
        let raw = std::fs::read(&file.path).unwrap();
        assert!(!raw
            .windows(32)
            .any(|window| window == created.master.as_bytes()));
        created.volume.embed_master(&created.master).unwrap();
        assert_eq!(created.volume.custody().unwrap(), MasterCustody::Embedded);
        assert_eq!(slots(&file.path), before);
        assert!(!std::fs::read(&file.path)
            .unwrap()
            .windows(MARKER.len())
            .any(|window| window == MARKER));
        drop(created.volume);

        // 关闭时 redb 会记下分配器状态，那一次提交会重密封被改写的页。
        // 取出主密钥本身不再改页。
        let volume = Volume::open(&file.path, None).unwrap();
        assert_eq!(read_meta(&volume, b"k"), MARKER);
        let after_open = slots(&file.path);
        let master = volume.extract_master().unwrap();
        assert_eq!(volume.custody().unwrap(), MasterCustody::External);
        assert_eq!(slots(&file.path), after_open);
        drop(volume);

        assert!(matches!(
            Volume::open(&file.path, None),
            Err(StoreError::Crypto(CryptoError::CustodyMismatch))
        ));
        let volume = Volume::open(&file.path, Some(&master)).unwrap();
        assert_eq!(read_meta(&volume, b"k"), MARKER);
    }

    fn flip_slot(path: &Path) {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        let at = HEADER_REGION as u64 + 32;
        file.seek(SeekFrom::Start(at)).unwrap();
        let mut byte = [0u8; 1];
        file.read_exact(&mut byte).unwrap();
        byte[0] ^= 0xff;
        file.seek(SeekFrom::Start(at)).unwrap();
        file.write_all(&byte).unwrap();
        file.sync_all().unwrap();
    }

    #[test]
    fn content_key_only_goes_into_an_empty_volume() {
        use crate::testing::{block, eid, TempDir};
        let (left_dir, right_dir) = (TempDir::new("key"), TempDir::new("key"));
        let left = left_dir.volume();
        std::fs::create_dir_all(&right_dir.path).unwrap();
        let created =
            Volume::create(&right_dir.path.join("v.redb"), MasterCustody::Embedded).unwrap();
        let mut right = created.volume;
        right
            .commit(
                crate::roots::MAIN_ROOT,
                None,
                crate::commit::CommitBatch {
                    blocks: vec![block(eid(1), vec![], b"mine")],
                    ..Default::default()
                },
            )
            .unwrap();
        let exported = left.export_content_key(&right.device_id()).unwrap();
        let err = right
            .install_content_key(&created.master, &left.device_id(), &exported)
            .unwrap_err();
        assert!(matches!(err, StoreError::NotEmpty));
        // 原来的钥匙还在：块照样读得出来。
        let view = right.view(crate::roots::MAIN_ROOT).unwrap();
        let head = view.heads(&eid(1)).unwrap();
        assert!(view.block(&head[0]).unwrap().is_some());
    }

    #[test]
    fn pool_key_roundtrip_rejects_wrong_context_and_sender() {
        let left_file = TempFile::new();
        let right_file = TempFile::new();
        let left = Volume::create(&left_file.path, MasterCustody::Embedded).unwrap();
        let mut right = Volume::create(&right_file.path, MasterCustody::External).unwrap();
        let left_id = left.volume.device_id();
        let right_id = right.volume.device_id();
        let context = b"synap.pool.v1/test-context";
        let frame = left
            .volume
            .frame_codec()
            .seal(FrameKind::Block, b"pool-key-payload")
            .unwrap();

        let weak = crate::crypto::DeviceId::from_bytes([0; 32]);
        assert!(matches!(
            left.volume.seal_pool_key(&weak, context),
            Err(StoreError::Crypto(CryptoError::WeakSharedSecret))
        ));

        let sealed = left.volume.seal_pool_key(&right_id, context).unwrap();
        assert!(matches!(
            right
                .volume
                .install_pool_key(&right.master, &left_id, b"other-context", &sealed),
            Err(StoreError::Crypto(CryptoError::Unwrap))
        ));
        assert!(matches!(
            right
                .volume
                .install_pool_key(&right.master, &right_id, context, &sealed),
            Err(StoreError::Crypto(CryptoError::Unwrap))
        ));

        right
            .volume
            .install_pool_key(&right.master, &left_id, context, &sealed)
            .unwrap();
        assert_eq!(
            right.volume.frame_codec().open(&frame).unwrap().plaintext,
            b"pool-key-payload"
        );

        let master = right.master;
        drop(right.volume);
        let reopened = Volume::open(&right_file.path, Some(&master)).unwrap();
        assert_eq!(
            reopened.frame_codec().open(&frame).unwrap().plaintext,
            b"pool-key-payload"
        );
    }

    #[test]
    fn volume_bytes_matches_the_open_file_and_ignores_siblings() {
        let file = TempFile::new();
        let created = Volume::create(&file.path, MasterCustody::Embedded).unwrap();
        let reported = created.volume.volume_bytes().unwrap();
        assert_eq!(reported, std::fs::metadata(&file.path).unwrap().len());
        assert!(reported >= HEADER_REGION as u64);

        let backup = file.path.with_extension("bak");
        std::fs::write(&backup, vec![0u8; 64 * 1024]).unwrap();
        assert_eq!(
            created.volume.volume_bytes().unwrap(),
            std::fs::metadata(&file.path).unwrap().len()
        );
        let _ = std::fs::remove_file(&backup);
    }

    #[test]
    fn pool_key_only_goes_into_an_empty_volume() {
        use crate::testing::{block, eid, TempDir};
        let left_dir = TempDir::new("pool-key");
        let right_dir = TempDir::new("pool-key");
        let left = left_dir.volume();
        std::fs::create_dir_all(&right_dir.path).unwrap();
        let created =
            Volume::create(&right_dir.path.join("v.redb"), MasterCustody::External).unwrap();
        let mut right = created.volume;
        let frame = right
            .frame_codec()
            .seal(FrameKind::Block, b"before")
            .unwrap();
        right
            .commit(
                crate::roots::MAIN_ROOT,
                None,
                crate::commit::CommitBatch {
                    blocks: vec![block(eid(1), vec![], b"mine")],
                    ..Default::default()
                },
            )
            .unwrap();
        let sealed = left
            .seal_pool_key(&right.device_id(), b"pool-context")
            .unwrap();
        let err = right
            .install_pool_key(&created.master, &left.device_id(), b"pool-context", &sealed)
            .unwrap_err();
        assert!(matches!(err, StoreError::NotEmpty));
        assert_eq!(
            right.frame_codec().open(&frame).unwrap().plaintext,
            b"before"
        );
        let view = right.view(crate::roots::MAIN_ROOT).unwrap();
        let head = view.heads(&eid(1)).unwrap();
        assert!(view.block(&head[0]).unwrap().is_some());
    }
}
