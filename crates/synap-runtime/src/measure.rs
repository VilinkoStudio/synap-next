//! 工作量计数，只在 `measure` 特性下编译。发布产物里没有它。
//!
//! 数的是插件解释状态：每个状态各有一份 LuaJIT 堆，建一个就要把插件源码完整跑一遍。
//! 计数是进程级的，用它的测试要独占一个进程。

use std::sync::atomic::{AtomicUsize, Ordering};

static CREATED: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// 到现在为止的解释状态数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LuaStates {
    /// 建过多少个。
    pub created: usize,
    /// 现在还留着多少个。
    pub live: usize,
}

/// 读当前计数。
pub fn lua_states() -> LuaStates {
    LuaStates {
        created: CREATED.load(Ordering::Relaxed),
        live: LIVE.load(Ordering::Relaxed),
    }
}

/// 跟着一个解释状态生灭。
pub(crate) struct Counted(());

impl Counted {
    pub(crate) fn new() -> Self {
        CREATED.fetch_add(1, Ordering::Relaxed);
        LIVE.fetch_add(1, Ordering::Relaxed);
        Self(())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}
