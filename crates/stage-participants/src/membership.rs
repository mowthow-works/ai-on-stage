//! 会場参加とスレッド参加の分離・多対多所属・既読位置管理モジュール（Issue #56 / #28 共通基盤）。
//!
//! Tauri や特定 UI に依存せず、`stage-participants` 内の純粋な Rust ライブラリとして完結する。
//! - **会場（Venue）**: `ParticipantRegistry` が接続・在席・承認・権限を管理する。
//! - **スレッド（Thread）**: `ThreadMembershipStore` が `(thread_id, participant_id)` の多対多所属、
//!   明示退出状態、`(participant_id, thread_id)` 単位の既読位置、およびローカル／ホスティングで
//!   差し替え可能な自動参加ポリシーを管理する。

use crate::{Participant, PresenceState};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// 会場入場時のスレッド自動参加ポリシー。
/// ローカル版は `LocalAutoJoin`、将来のホスティング版（#28）は `ExplicitOnly` を選択できる。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoJoinPolicy {
    /// ローカル版既定: 進行中スレッド、なければ選択中の未閉会スレッドへ自動参加する。
    /// 閉会済みスレッドおよび `(thread_id, participant_id)` で明示退出済みのスレッドには自動参加させない。
    LocalAutoJoin,
    /// ホスティング版向け: 会場入場時に自動参加させず、明示的なスレッド参加操作のみで参加する。
    ExplicitOnly,
}

impl Default for AutoJoinPolicy {
    fn default() -> Self {
        Self::LocalAutoJoin
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadJoinOutcome {
    Joined,
    AlreadyMember,
    SkippedExplicitlyLeft,
    SkippedPolicy,
    SkippedClosedThread,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadLeaveOutcome {
    Left { remaining_members: usize },
    NotMember,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMembershipSnapshot {
    pub thread_id: String,
    pub member_ids: Vec<String>,
    pub explicitly_left_ids: Vec<String>,
}

/// 会場参加と独立した、スレッド単位の多対多所属・明示退出・既読位置ストア。
/// ローカル版ではアプリ起動＝開場・終了＝閉場のためインメモリ管理とし、履歴は JSONL へ追記する。
#[derive(Debug, Default)]
pub struct ThreadMembershipStore {
    policy: AutoJoinPolicy,
    /// `thread_id -> 参加中 participant_id 一覧`（参加順を保持、空 Vec でも追跡済みスレッドを表す）
    members: HashMap<String, Vec<String>>,
    /// `(thread_id, participant_id)` 単位の明示退出集合（自動参加による再復帰を防止）
    explicitly_left: HashSet<(String, String)>,
    /// `(participant_id, thread_id) -> 既読 res_no`（スレッドごとに独立管理）
    read_cursors: HashMap<(String, String), u32>,
}

impl ThreadMembershipStore {
    pub fn new(policy: AutoJoinPolicy) -> Self {
        Self {
            policy,
            members: HashMap::new(),
            explicitly_left: HashSet::new(),
            read_cursors: HashMap::new(),
        }
    }

    pub fn policy(&self) -> AutoJoinPolicy {
        self.policy
    }

    pub fn set_policy(&mut self, policy: AutoJoinPolicy) {
        self.policy = policy;
    }

    /// 新規スレッド作成時専用の初期化。
    /// 作成時点の会場参加者（または明示指定された初期参加者）を重複除去して登録する。
    /// 明示退出は `(thread_id, participant_id)` 単位のため、新規スレッド作成時は他スレッドの退出状態を引き継がない。
    pub fn initialize_new_thread(&mut self, thread_id: &str, initial_member_ids: &[String]) {
        let mut deduped: Vec<String> = Vec::with_capacity(initial_member_ids.len());
        for pid in initial_member_ids {
            let trimmed = pid.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !deduped.iter().any(|existing| existing == trimmed) {
                deduped.push(trimmed.to_string());
            }
        }
        self.explicitly_left.retain(|(tid, _)| tid != thread_id);
        self.members.insert(thread_id.to_string(), deduped);
    }

    /// 既存スレッドを空または履歴から追跡対象として登録する（既に追跡中なら何もしない）。
    pub fn ensure_thread_tracked(&mut self, thread_id: &str) {
        self.members.entry(thread_id.to_string()).or_default();
    }

    pub fn is_thread_tracked(&self, thread_id: &str) -> bool {
        self.members.contains_key(thread_id)
    }

    /// 明示的なスレッド参加（または明示退出後の再参加）。
    /// 閉会済みスレッドには参加できない。成功時は当該 `(thread_id, participant_id)` の明示退出フラグを解除する。
    pub fn join_thread_explicit(
        &mut self,
        thread_id: &str,
        participant_id: &str,
        is_thread_closed: bool,
    ) -> ThreadJoinOutcome {
        if is_thread_closed {
            return ThreadJoinOutcome::SkippedClosedThread;
        }
        let tid = thread_id.trim();
        let pid = participant_id.trim();
        if tid.is_empty() || pid.is_empty() {
            return ThreadJoinOutcome::AlreadyMember;
        }
        self.explicitly_left.remove(&(tid.to_string(), pid.to_string()));
        let list = self.members.entry(tid.to_string()).or_default();
        if list.iter().any(|existing| existing == pid) {
            ThreadJoinOutcome::AlreadyMember
        } else {
            list.push(pid.to_string());
            ThreadJoinOutcome::Joined
        }
    }

    /// 後から会場へ入場した参加者の自動参加先を決定し、ポリシーに従って参加処理を行う。
    /// - `AutoJoinPolicy::ExplicitOnly`: 常に `None`（自動参加しない）
    /// - `AutoJoinPolicy::LocalAutoJoin`:
    ///   1. 進行中スレッド（未閉会）があればそこへ自動参加
    ///   2. なければ現在選択中の未閉会スレッドへ自動参加
    ///   3. 閉会済みスレッドには自動参加させない
    ///   4. `(thread_id, participant_id)` が明示退出済みなら自動参加で復帰させない
    pub fn auto_join_on_venue_enter(
        &mut self,
        participant_id: &str,
        running_thread: Option<(&str, bool)>,
        selected_thread: Option<(&str, bool)>,
    ) -> Option<(String, ThreadJoinOutcome)> {
        if self.policy == AutoJoinPolicy::ExplicitOnly {
            return None;
        }
        let pid = participant_id.trim();
        if pid.is_empty() {
            return None;
        }

        let target_tid = match running_thread {
            Some((tid, false)) if !tid.trim().is_empty() => Some(tid.trim()),
            _ => match selected_thread {
                Some((tid, false)) if !tid.trim().is_empty() => Some(tid.trim()),
                _ => None,
            },
        }?;

        let key = (target_tid.to_string(), pid.to_string());
        if self.explicitly_left.contains(&key) {
            return Some((target_tid.to_string(), ThreadJoinOutcome::SkippedExplicitlyLeft));
        }

        let list = self.members.entry(target_tid.to_string()).or_default();
        if list.iter().any(|existing| existing == pid) {
            Some((target_tid.to_string(), ThreadJoinOutcome::AlreadyMember))
        } else {
            list.push(pid.to_string());
            Some((target_tid.to_string(), ThreadJoinOutcome::Joined))
        }
    }

    /// 明示的なスレッド退出。
    /// 会場セッションや別スレッドの参加状態には一切影響を与えず、
    /// 当該 `(thread_id, participant_id)` のみを明示退出済みとして保持する。
    pub fn leave_thread_explicit(
        &mut self,
        thread_id: &str,
        participant_id: &str,
    ) -> ThreadLeaveOutcome {
        let tid = thread_id.trim();
        let pid = participant_id.trim();
        if tid.is_empty() || pid.is_empty() {
            return ThreadLeaveOutcome::NotMember;
        }
        self.explicitly_left.insert((tid.to_string(), pid.to_string()));
        let list = self.members.entry(tid.to_string()).or_default();
        let before = list.len();
        list.retain(|existing| existing != pid);
        if list.len() < before {
            ThreadLeaveOutcome::Left {
                remaining_members: list.len(),
            }
        } else {
            ThreadLeaveOutcome::NotMember
        }
    }

    /// 会場からの退出（`board_leave` / 強制退出 / 一括退出）時に全スレッドから参加状態を除去する。
    /// 戻り値: 実際に退出が発生した `(thread_id, remaining_member_count)` の一覧。
    pub fn remove_from_venue(&mut self, participant_id: &str) -> Vec<(String, usize)> {
        let pid = participant_id.trim();
        if pid.is_empty() {
            return Vec::new();
        }
        let mut affected = Vec::new();
        for (tid, list) in &mut self.members {
            let before = list.len();
            list.retain(|existing| existing != pid);
            if list.len() < before {
                affected.push((tid.clone(), list.len()));
            }
        }
        affected
    }

    pub fn is_member(&self, thread_id: &str, participant_id: &str) -> bool {
        self.members
            .get(thread_id)
            .map(|list| list.iter().any(|existing| existing == participant_id))
            .unwrap_or(false)
    }

    pub fn members_of(&self, thread_id: &str) -> Vec<String> {
        self.members.get(thread_id).cloned().unwrap_or_default()
    }

    pub fn member_count(&self, thread_id: &str) -> usize {
        self.members.get(thread_id).map(|l| l.len()).unwrap_or(0)
    }

    pub fn threads_of(&self, participant_id: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .members
            .iter()
            .filter_map(|(tid, list)| {
                if list.iter().any(|p| p == participant_id) {
                    Some(tid.clone())
                } else {
                    None
                }
            })
            .collect();
        out.sort();
        out
    }

    pub fn is_explicitly_left(&self, thread_id: &str, participant_id: &str) -> bool {
        self.explicitly_left
            .contains(&(thread_id.to_string(), participant_id.to_string()))
    }

    pub fn snapshot_for_thread(&self, thread_id: &str) -> ThreadMembershipSnapshot {
        let member_ids = self.members_of(thread_id);
        let mut explicitly_left_ids: Vec<String> = self
            .explicitly_left
            .iter()
            .filter_map(|(tid, pid)| {
                if tid == thread_id {
                    Some(pid.clone())
                } else {
                    None
                }
            })
            .collect();
        explicitly_left_ids.sort();
        ThreadMembershipSnapshot {
            thread_id: thread_id.to_string(),
            member_ids,
            explicitly_left_ids,
        }
    }

    /// `(participant_id, thread_id)` 単位の既読位置を単調増加で更新する。
    /// 別スレッドの既読位置には影響しない。
    pub fn advance_read_cursor(&mut self, participant_id: &str, thread_id: &str, res_no: u32) -> u32 {
        let key = (participant_id.to_string(), thread_id.to_string());
        let entry = self.read_cursors.entry(key).or_insert(0);
        if res_no > *entry {
            *entry = res_no;
        }
        *entry
    }

    pub fn read_cursor(&self, participant_id: &str, thread_id: &str) -> u32 {
        self.read_cursors
            .get(&(participant_id.to_string(), thread_id.to_string()))
            .copied()
            .unwrap_or(0)
    }

    /// 司会およびリレー指名候補を「スレッド参加 ∩ 既存権限・接続条件」で抽出する。
    /// 追跡済みスレッドであれば参加メンバーのみを返し、空スレッド時は空 Vec を返す。
    pub fn filter_nomination_candidates(
        &self,
        thread_id: &str,
        venue_participants: &[Participant],
        has_adapter: impl Fn(&str) -> bool,
    ) -> Vec<Participant> {
        let tracked = self.is_thread_tracked(thread_id);
        venue_participants
            .iter()
            .filter(|p| {
                (!tracked || self.is_member(thread_id, &p.participant_id))
                    && p.permissions.can_relay
                    && p.permissions.can_post
                    && p.presence != PresenceState::Offline
                    && has_adapter(&p.participant_id)
            })
            .cloned()
            .collect()
    }

    /// スレッドの舞台表示対象（発言有無を問わずスレッド参加中の会場メンバー）を抽出する。
    /// 追跡済みスレッドであればスレッド参加者のみを返す。
    pub fn filter_stage_participants(
        &self,
        thread_id: &str,
        venue_participants: &[Participant],
    ) -> Vec<Participant> {
        if !self.is_thread_tracked(thread_id) {
            return venue_participants.to_vec();
        }
        venue_participants
            .iter()
            .filter(|p| self.is_member(thread_id, &p.participant_id))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClientKind, ParticipantManifest, ParticipantPermissions};

    fn make_participant(id: &str, name: &str, can_relay: bool, presence: PresenceState) -> Participant {
        Participant {
            participant_id: id.to_string(),
            session_id: Some(format!("sess_{}", id)),
            display_name: name.to_string(),
            owner_label: None,
            identity_key: None,
            client_kind: ClientKind::Agent,
            permissions: ParticipantPermissions {
                can_read: true,
                can_post: can_relay,
                can_relay,
                tts_enabled: true,
            },
            presence,
            manifest: ParticipantManifest::default(),
            declared_capabilities: None,
            last_seen_at: "2026-12-30T15:00:00+09:00".to_string(),
        }
    }

    #[test]
    fn many_to_many_membership_read_cursors_and_explicit_leave_isolation() {
        let mut store = ThreadMembershipStore::new(AutoJoinPolicy::LocalAutoJoin);
        store.initialize_new_thread("t1", &["p_a".into(), "p_b".into()]);
        store.initialize_new_thread("t2", &["p_a".into(), "p_c".into()]);

        // A は t1 と t2 の両方に所属
        assert_eq!(store.threads_of("p_a"), vec!["t1".to_string(), "t2".to_string()]);
        assert!(store.is_member("t1", "p_a"));
        assert!(store.is_member("t2", "p_a"));

        // t1 を読んでも t2 の既読位置は変わらない
        assert_eq!(store.advance_read_cursor("p_a", "t1", 5), 5);
        assert_eq!(store.read_cursor("p_a", "t1"), 5);
        assert_eq!(store.read_cursor("p_a", "t2"), 0);
        // 単調増加（古い値で巻き戻らない）
        assert_eq!(store.advance_read_cursor("p_a", "t1", 3), 5);

        // t1 から明示退出しても t2 の参加状態は維持される
        assert_eq!(
            store.leave_thread_explicit("t1", "p_a"),
            ThreadLeaveOutcome::Left { remaining_members: 1 }
        );
        assert!(!store.is_member("t1", "p_a"));
        assert!(store.is_explicitly_left("t1", "p_a"));
        assert!(store.is_member("t2", "p_a"));
        assert!(!store.is_explicitly_left("t2", "p_a"));

        // 自動参加では t1 に復帰しない
        assert_eq!(
            store.auto_join_on_venue_enter("p_a", Some(("t1", false)), None),
            Some(("t1".to_string(), ThreadJoinOutcome::SkippedExplicitlyLeft))
        );
        assert!(!store.is_member("t1", "p_a"));

        // 明示的な再参加で t1 に復帰し、明示退出フラグが解除される
        assert_eq!(
            store.join_thread_explicit("t1", "p_a", false),
            ThreadJoinOutcome::Joined
        );
        assert!(store.is_member("t1", "p_a"));
        assert!(!store.is_explicitly_left("t1", "p_a"));
    }

    #[test]
    fn auto_join_policy_respects_running_selected_closed_and_hosting_mode() {
        let mut local = ThreadMembershipStore::new(AutoJoinPolicy::LocalAutoJoin);
        local.initialize_new_thread("t_open", &["p_a".into()]);
        local.initialize_new_thread("t_run", &["p_a".into()]);
        local.initialize_new_thread("t_closed", &["p_a".into()]);

        // 進行中スレッドがあれば選択中より優先
        assert_eq!(
            local.auto_join_on_venue_enter("p_b", Some(("t_run", false)), Some(("t_open", false))),
            Some(("t_run".to_string(), ThreadJoinOutcome::Joined))
        );
        assert!(local.is_member("t_run", "p_b"));
        assert!(!local.is_member("t_open", "p_b"));

        // 進行中がなければ選択中の未閉会スレッドへ
        assert_eq!(
            local.auto_join_on_venue_enter("p_c", None, Some(("t_open", false))),
            Some(("t_open".to_string(), ThreadJoinOutcome::Joined))
        );

        // 閉会済みスレッドには自動参加も明示参加もさせない
        assert_eq!(
            local.auto_join_on_venue_enter("p_d", None, Some(("t_closed", true))),
            None
        );
        assert_eq!(
            local.join_thread_explicit("t_closed", "p_d", true),
            ThreadJoinOutcome::SkippedClosedThread
        );
        assert!(!local.is_member("t_closed", "p_d"));

        // ホスティング版（ExplicitOnly）では自動参加しない
        let mut hosted = ThreadMembershipStore::new(AutoJoinPolicy::ExplicitOnly);
        hosted.initialize_new_thread("t_run", &["p_a".into()]);
        assert_eq!(
            hosted.auto_join_on_venue_enter("p_b", Some(("t_run", false)), Some(("t_run", false))),
            None
        );
        assert!(!hosted.is_member("t_run", "p_b"));
    }

    #[test]
    fn nomination_and_stage_filtering_restricts_to_thread_members_and_handles_zero_members() {
        let mut store = ThreadMembershipStore::new(AutoJoinPolicy::LocalAutoJoin);
        store.initialize_new_thread("t1", &["p_a".into(), "p_b".into()]);

        let venue = vec![
            make_participant("p_a", "アリス", true, PresenceState::Online),
            make_participant("p_b", "ボブ", true, PresenceState::Online),
            make_participant("p_c", "キャロル", true, PresenceState::Online),
        ];

        // 会場に A・B・C がいても、t1 参加の A・B だけが舞台表示・指名候補に入る
        let stage_ids: Vec<String> = store
            .filter_stage_participants("t1", &venue)
            .into_iter()
            .map(|p| p.participant_id)
            .collect();
        assert_eq!(stage_ids, vec!["p_a".to_string(), "p_b".to_string()]);

        let nom_ids: Vec<String> = store
            .filter_nomination_candidates("t1", &venue, |_| true)
            .into_iter()
            .map(|p| p.participant_id)
            .collect();
        assert_eq!(nom_ids, vec!["p_a".to_string(), "p_b".to_string()]);

        // 全員退出で 0 名になった追跡済みスレッドは空を返す（会場へフォールバックしない）
        assert_eq!(
            store.leave_thread_explicit("t1", "p_a"),
            ThreadLeaveOutcome::Left { remaining_members: 1 }
        );
        assert_eq!(
            store.leave_thread_explicit("t1", "p_b"),
            ThreadLeaveOutcome::Left { remaining_members: 0 }
        );
        assert!(store.filter_stage_participants("t1", &venue).is_empty());
        assert!(store.filter_nomination_candidates("t1", &venue, |_| true).is_empty());
    }
}
