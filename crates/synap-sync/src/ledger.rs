//! 一条会话里，对端已经证明拥有什么。
//!
//! 直连会话的两个方向共用这一份账：要不要送、送哪些、能不能说「两边一样」，
//! 都只从这里得出。账上只有两种来源：对端自己说过的，和本机亲手比较出来的。
//! 换一条会话就从空账重新开始，因为对端可能换过、恢复过它的资料库。
//!
//! 主库只增不减，所以「拥有某个根下的全部事实」一旦成立就一直成立。

use std::collections::HashSet;

use synap_core::{NodeHash, SyncId};

use crate::Difference;

/// `blockset` 根。空库是 `None`。
pub type Root = Option<NodeHash>;

/// 对端拥有 `base` 里除 `lacks` 之外的一切。
#[derive(Debug, Clone)]
struct Held {
    base: Root,
    lacks: Vec<SyncId>,
    /// 对端能认出的旧根，用来说明这次增量是从哪里接着送的。
    since: Root,
}

/// 接下来该为对端做什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// main 里的一切对端都有了。
    Confirmed,
    /// 对端有 `since` 的全部内容，再送这些就齐了。
    Deliver { since: Root, ids: Vec<SyncId> },
    /// 不知道对端有什么，要比较两边的树。
    Compare,
}

/// 一端说「我的 main 现在在这里」。两个方向走不同的流，先说的可能后到，
/// 所以带上本会话里的次序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word {
    pub turn: u64,
    pub root: Root,
}

/// 一条会话的账。
#[derive(Debug, Default)]
pub struct Ledger {
    held: Option<Held>,
    /// 对端给过、还没有并进 `held` 的身份。它当然都有。
    given: HashSet<SyncId>,
    /// 对端最近一次说起的它自己的根。
    theirs: Option<Word>,
    /// 本机已经全部拥有的、对端最近的那个根。它的下一次增量从这里接。
    taken: Option<Root>,
    /// 本机最近两次告诉对端的自己的根。
    stated: [Option<Root>; 2],
    turn: u64,
}

impl Ledger {
    /// 已经比较过。
    pub fn known(&self) -> bool {
        self.held.is_some()
    }

    /// 算增量时的起点。
    pub fn base(&self) -> Option<Root> {
        self.held.as_ref().map(|held| held.base)
    }

    /// 按 main 现在的根和它比 [`base`](Self::base) 多出的身份，决定下一步。
    /// `added` 是 `None` 表示起点的节点已经回收，只能重新比较。
    pub fn plan(&mut self, main: Root, added: Option<Vec<SyncId>>) -> Plan {
        let (Some(held), Some(added)) = (self.held.as_mut(), added) else {
            self.held = None;
            return Plan::Compare;
        };
        held.lacks.extend(added);
        held.lacks.retain(|id| !self.given.remove(id));
        held.base = main;
        if held.lacks.is_empty() {
            return Plan::Confirmed;
        }
        Plan::Deliver {
            since: held.since,
            ids: held.lacks.clone(),
        }
    }

    /// 本机要把自己的根告诉对端。
    pub fn state(&mut self, root: Root) -> Word {
        if self.stated[0] != Some(root) {
            self.stated = [Some(root), self.stated[0]];
        }
        self.turn += 1;
        Word {
            turn: self.turn,
            root,
        }
    }

    /// 对端说起它自己的根。迟到的旧话不算数，返回 `false`。
    fn hear(&mut self, word: Word) -> bool {
        let news = self.theirs.is_none_or(|last| last.turn < word.turn);
        if news {
            self.theirs = Some(word);
        }
        news
    }

    /// 对端确认拥有 `root` 里的一切，并说它自己现在在 `theirs`。
    pub fn confirmed(&mut self, root: Root, theirs: Word) {
        self.held = Some(Held {
            base: root,
            lacks: Vec::new(),
            since: root,
        });
        if self.hear(theirs) && theirs.root == root {
            self.taken = Some(root);
        }
    }

    /// 本机确实拥有 `since` 里的一切，可以接着收增量。
    pub fn continues(&self, since: Root) -> bool {
        self.taken == Some(since) || self.stated.contains(&Some(since))
    }

    /// 对端报出自己的根，还没有收完。
    pub fn offered(&mut self, theirs: Word) {
        self.hear(theirs);
    }

    /// 对端送来这些。要在写进 main 之前记下，否则 main 一变就会把它们送回去。
    pub fn given(&mut self, ids: impl IntoIterator<Item = SyncId>) {
        self.given.extend(ids);
    }

    /// 和对端的 `theirs` 比较完，`mine` 是比较时 main 的根。
    pub fn compared(&mut self, theirs: Root, difference: &Difference) {
        self.held = Some(Held {
            base: difference.main,
            lacks: difference.surplus.clone(),
            since: theirs,
        });
        self.given = difference.missing.iter().copied().collect();
    }

    /// 本机已经拥有对端报出的 `root` 里的一切。
    pub fn took(&mut self, root: Root) {
        self.taken = Some(root);
    }

    /// 账和现实对不上，下次从比较开始。
    pub fn doubt(&mut self) {
        self.held = None;
    }

    /// 对端最近说的根就是本机的 main。根由内容决定，根相同就是两边的事实相同，
    /// 不需要再从别的记录里推断。
    pub fn settled(&self, main: Root) -> bool {
        self.theirs.is_some_and(|word| word.root == main)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(n: u8) -> Root {
        Some(NodeHash::from_bytes([n; 32]))
    }

    fn says(turn: u64, at: u8) -> Word {
        Word {
            turn,
            root: root(at),
        }
    }

    fn ids(list: &[u8]) -> Vec<SyncId> {
        list.iter().map(|n| SyncId::from_bytes([*n; 32])).collect()
    }

    fn aligned(at: u8) -> Ledger {
        let mut ledger = Ledger::default();
        ledger.state(root(at));
        ledger.confirmed(root(at), says(1, at));
        ledger
    }

    #[test]
    fn a_new_session_compares_before_it_claims_anything() {
        let mut ledger = Ledger::default();
        assert!(!ledger.known());
        assert_eq!(ledger.plan(root(1), None), Plan::Compare);
        assert!(!ledger.settled(root(1)));
    }

    #[test]
    fn one_comparison_serves_both_directions() {
        let mut ledger = Ledger::default();
        ledger.offered(says(1, 9));
        ledger.compared(
            root(9),
            &Difference {
                main: root(1),
                missing: ids(&[7]),
                surplus: ids(&[3]),
            },
        );
        // main 收下对端的 7 以后变成 root(2)，只欠对端 3。
        ledger.took(root(9));
        assert_eq!(
            ledger.plan(root(2), Some(ids(&[7]))),
            Plan::Deliver {
                since: root(9),
                ids: ids(&[3])
            }
        );
        assert!(!ledger.settled(root(2)));
        ledger.confirmed(root(2), says(2, 2));
        assert_eq!(ledger.plan(root(2), Some(vec![])), Plan::Confirmed);
        assert!(ledger.settled(root(2)));
    }

    #[test]
    fn facts_are_not_echoed_to_whoever_gave_them() {
        let mut ledger = aligned(1);
        ledger.offered(says(2, 2));
        ledger.given(ids(&[5]));
        // 库已经写入、`took` 还没记上时，main 的通知可能先到。
        assert_eq!(ledger.plan(root(2), Some(ids(&[5]))), Plan::Confirmed);
        ledger.took(root(2));
        assert!(ledger.settled(root(2)));
    }

    #[test]
    fn an_undelivered_offer_is_still_owed_with_later_writes() {
        let mut ledger = aligned(1);
        let first = ledger.plan(root(2), Some(ids(&[5])));
        assert_eq!(
            first,
            Plan::Deliver {
                since: root(1),
                ids: ids(&[5])
            }
        );
        // 没有等到确认，又写了一条。
        assert_eq!(
            ledger.plan(root(3), Some(ids(&[6]))),
            Plan::Deliver {
                since: root(1),
                ids: ids(&[5, 6])
            }
        );
    }

    #[test]
    fn a_collected_base_falls_back_to_comparing() {
        let mut ledger = aligned(1);
        assert_eq!(ledger.plan(root(2), None), Plan::Compare);
        assert!(!ledger.known());
    }

    #[test]
    fn increments_must_continue_from_something_this_device_holds() {
        let mut ledger = aligned(1);
        assert!(ledger.continues(root(1)));
        assert!(!ledger.continues(root(4)));
        ledger.state(root(2));
        assert!(ledger.continues(root(1)) && ledger.continues(root(2)));
        ledger.took(root(4));
        assert!(ledger.continues(root(4)));
    }

    #[test]
    fn a_peer_that_moved_on_is_not_settled() {
        let mut ledger = aligned(1);
        assert!(ledger.settled(root(1)));
        ledger.offered(says(2, 2));
        assert!(!ledger.settled(root(1)));
    }
    #[test]
    fn an_older_word_that_arrives_late_is_ignored() {
        let mut ledger = aligned(1);
        // 对端先确认（自己还在 1），随后走到 3 并送来；3 先到。
        ledger.offered(says(3, 3));
        ledger.took(root(3));
        ledger.confirmed(root(3), says(2, 1));
        assert!(ledger.settled(root(3)));
    }

    #[test]
    fn deliveries_that_cross_end_in_agreement() {
        // 对端在 9，本机在 1，互相缺一条；两边同时在送。
        let mut ledger = Ledger::default();
        ledger.offered(says(1, 9));
        ledger.compared(
            root(9),
            &Difference {
                main: root(1),
                missing: ids(&[7]),
                surplus: ids(&[3]),
            },
        );
        ledger.plan(root(1), Some(vec![]));
        ledger.state(root(1));
        // 对端先收下 3，已经走到并集 2；本机这时才收下 7，也走到 2。
        ledger.confirmed(root(1), says(2, 2));
        ledger.took(root(9));
        assert_eq!(ledger.plan(root(2), Some(ids(&[7]))), Plan::Confirmed);
        assert!(ledger.settled(root(2)));
    }
}
