//! 邮箱输入模式（`@` 后缀触发 + 后缀补全）。
//!
//! 夺取骨架（`try_prefix_hijack` / `active_hijack_buffer` / `can_rewind` / `rewind_hijack`）住在
//! `handle_url.rs`，本模式共用，只在闸门里多一条判据。本文件结构刻意与 `handle_url.rs` 逐行
//! 平行，否则两个模式的退格/光标/Esc 行为会悄悄分叉。
//!
//! 触发判据是后缀不是前缀：本键是 `@` 且缓冲非空（`abc` + `@`），见
//! `docs/design/prefix-hijack-modes.md` §5.2。空缓冲按 `@` 刻意不触发：单独打 `@` 该走标点流水线；
//! 「缓冲非空」同时就是用户名。
//!
//! C++ 侧不用改：`@`（Shift+2）在 `CHotkeyManager::ClassifyInputKey` 归 `Punctuation`，中文模式
//! 无条件吃；模式内续打的 `.`/`-`/`_`/数字同理。本模式只让 Rust 多出字，是「C++ 吃键集 ⊆
//! Rust 出字集」的安全方向。

use crate::coordinator::{Coordinator, State, numpad_char, printable_char};
use crate::pipeline::{ModeKind, Rewind, RewindOrigin};
use crate::preedit_cursor;
use tracing::debug;
use wind_bridge::handler::{KeyAction, KeyEventData};
use wind_ipc::protocol::{MOD_SHIFT, MOD_SHORTCUT};
use wind_keys::keymap;

/// 用户名与后缀的分隔符。
pub(crate) const EMAIL_AT: char = '@';

impl Coordinator {
    /// 进入邮箱模式：以 `用户名@` 作初始缓冲，清空普通输入/候选。
    ///
    /// 登记夺取回退：snapshot = 夺取前的正常输入（= 用户名），host_text = `用户名@`。
    /// `origin` 决定快照从哪个缓冲取、回退放回哪条流（见 [`RewindOrigin`]）：正常流走
    /// `try_prefix_hijack`；临英由 `handle_temp_english_key` 转交（五笔用户名常超过四码，正常流
    /// 早已顶字上屏，只有临英能攒到 `@`）；快捷输入由 `handle_mix_key` 转交（`mix_email_handoff`）。
    pub(crate) fn enter_email_mode(
        &self,
        state: &mut State,
        buffer: String,
        origin: RewindOrigin,
    ) -> KeyAction {
        // 夺取前的缓冲即回退快照（`@` 是刚按下的那一键，不在快照里）。
        let snapshot = match origin {
            RewindOrigin::Normal => state.input_buffer.clone(),
            RewindOrigin::TempEnglish => state.temp_english_buffer.clone(),
            RewindOrigin::Mix { .. } => state.mix_buffer.clone(),
        };
        state.input_buffer.clear();
        state.temp_english_buffer.clear();
        state.temp_english_prefix.clear();
        state.temp_english_cursor = 0;
        // 快捷输入的组合态（与 `exit_mix_mode` 清的同一组，`committed_*` 除外——转交闸门
        // 要求它为空）。不走 `exit_mix_mode`：它会把刚要登记的回退一并作废。
        if matches!(origin, RewindOrigin::Mix { .. }) {
            state.mix_buffer.clear();
            state.mix_cursor = 0;
            state.mix_repeat = false;
            state.mix_prefix.clear();
            state.english_case_variant = crate::english_candidates::CaseVariant::default();
        }
        state.candidates.clear();
        state.active = Some(ModeKind::Email);
        state.email_buffer = buffer.clone();
        state.email_cursor = state.email_buffer.len(); // 夺取进入时缓冲已有内容，光标落末尾
        state.preedit = buffer.clone();
        state.rewind = Some(Rewind {
            snapshot,
            host_text: buffer,
            origin,
        });
        self.update_email_candidates(state);
        self.notify_ui_update(state);
        let disp = state.email_buffer.clone();
        debug!("Entered email mode (len={})", disp.chars().count());
        KeyAction::UpdateComposition {
            text: disp.clone(),
            caret_pos: disp.chars().count() as u32,
        }
    }

    /// 退出邮箱模式并清空相关状态（含作废回退登记）。
    ///
    /// 与 `active_hijack_buffer` / `rewind_hijack` / `cancel_session` /
    /// `reset_exclusive_modes` 四处成对：那边认得本模式、这边漏了收尾，症状是
    /// 「退得出去但状态不对」，且只在退到边界那一次出现。
    pub(crate) fn exit_email_mode(&self, state: &mut State) {
        state.active = None;
        state.email_buffer.clear();
        state.email_cursor = 0;
        state.candidates.clear();
        // 与 `exit_url_mode` 同步：只清候选不清翻页视图的话，`current_page` /
        // `selected_index` 会带着上一次的值进入下一个会话。
        self.reset_candidate_view(state);
        state.preedit.clear();
        state.rewind = None;
    }

    /// 缓冲里 `@` 之后的部分（已打的后缀片段）。没有 `@` 时返回空串。
    ///
    /// 取最后一个 `@`：邮箱本体不该含第二个 `@`，但用户手滑打出 `a@b@` 时，按最后
    /// 一个切分才能让他继续把后半截打完，按第一个切则会拿 `b@` 去查后缀、一条也匹配不上。
    pub(crate) fn email_suffix_part(buffer: &str) -> &str {
        match buffer.rfind(EMAIL_AT) {
            Some(i) => &buffer[i + EMAIL_AT.len_utf8()..],
            None => "",
        }
    }

    /// 缓冲里 `@` 之前的部分（用户名）。没有 `@` 时返回整串。
    pub(crate) fn email_user_part(buffer: &str) -> &str {
        match buffer.rfind(EMAIL_AT) {
            Some(i) => &buffer[..i],
            None => buffer,
        }
    }

    /// 邮箱模式按键处理：可见 ASCII 原样累积；空格/回车上屏；退格删空退出；Esc 放弃。
    ///
    /// 结构与 [`Coordinator::handle_url_key`] 平行，差异只在候选来源与上屏时记什么学习
    /// 数据两处。
    pub(crate) fn handle_email_key(&self, state: &mut State, data: &KeyEventData) -> KeyAction {
        // 缓冲变化后：重算候选 + 同步 preedit + 刷新候选窗，再返回组合区动作。
        let refresh = |this: &Self, state: &mut State| -> KeyAction {
            this.update_email_candidates(state);
            this.notify_ui_update(state);
            KeyAction::UpdateComposition {
                text: state.email_buffer.clone(),
                caret_pos: this.overlay_caret(state),
            }
        };
        // Ctrl/Alt 组合守卫（见 `overlay_ctrl_alt_guard`）：必须最先，否则组合键会落到
        // 下方 `printable_char` 臂被当成邮箱字符（`Ctrl+V` 粘贴时凭空多一个 v）。
        if let Some(act) =
            self.overlay_ctrl_alt_guard(state, data, !state.email_buffer.is_empty(), |s, st| {
                s.exit_email_mode(st)
            })
        {
            return act;
        }
        // 会话态按键绑定（`keys.session_actions`）+ 候选导航。网址模式当年漏接这条，
        // `cancel` 动词一加进来就变成「Tab 按了没反应」——新 overlay 一律先接上。
        if let Some(act) = self.handle_candidate_nav(state, data) {
            return act;
        }
        // 编码区光标移动（左右 / Home / End）
        if let Some(act) = self.overlay_cursor_key(state, data) {
            return act;
        }
        match data.key_code {
            // Esc：放弃退出（无上屏），实现收口在 `cancel_session`。
            keymap::VK_ESCAPE => self.cancel_session(state),
            keymap::VK_BACK | keymap::VK_DELETE => {
                // 退格删光标前 / Delete 删光标后。缓冲被删空 → 退出模式（无论前删后删，
                // 否则会留下空组合区）；本就空缓冲时只有退格退出，Delete 只吃键。
                //
                // 注：退到夺取边界（`abc@`）再按退格走的是 `rewind_hijack`，在
                // `message_handler` 里先于本函数拦截，够不到这里。
                let backward = data.key_code == keymap::VK_BACK;
                let removed = {
                    let mut ed = preedit_cursor::BufEdit::new(
                        &mut state.email_buffer,
                        &mut state.email_cursor,
                    );
                    if backward {
                        ed.backspace()
                    } else {
                        ed.delete()
                    }
                };
                if state.email_buffer.is_empty() && (removed || backward) {
                    self.exit_email_mode(state);
                    self.notify_ui_hide();
                    KeyAction::ClearComposition
                } else if removed {
                    refresh(self, state)
                } else {
                    // 退格时光标已在最左 / Delete 时已在末尾：吃掉不透传。
                    KeyAction::Consumed
                }
            }
            // 空格选候选、回车上屏原文（分工见 `mode_completion.rs` 文件头）。
            // 不要把这两个键并回一条 —— 那样打了一半的邮箱就再也上不了屏。
            // 有候选那一支与 `commit_highlighted` 动词同一出口；无候选上屏原文。
            keymap::VK_SPACE => self
                .commit_highlighted(state)
                .unwrap_or_else(|| self.commit_email(state, true)),
            keymap::VK_RETURN => self.commit_email(state, false),
            _ => {
                let shift = data.modifiers & MOD_SHIFT != 0;
                // 小键盘键（direct 语义）回退 numpad_char：数字/`.`/`-` 都是合法邮箱内容
                // → 与主键盘同样入缓冲（follow_main 时键已在入口归一化）。同网址模式。
                if let Some(ch) =
                    printable_char(data.key_code, shift).or_else(|| numpad_char(data.key_code))
                {
                    preedit_cursor::BufEdit::new(&mut state.email_buffer, &mut state.email_cursor)
                        .insert(ch);
                    refresh(self, state)
                } else {
                    // 其它非可打印键：消费但不改缓冲
                    KeyAction::Consumed
                }
            }
        }
    }

    /// 码表方案里，字面缓冲能否当邮箱用户名攒着（[`Self::email_username_digit`] 的开关闸门）。
    ///
    /// 三个条件缺一不可：
    /// - `input.email.enabled`：功能归属，关着时一切照旧；
    /// - 当前引擎是纯码表：拼音的空码（`v`）不是用户名，数字仍按 `keys.overflow.number_key` 走；
    /// - `clear_on_empty_max` 关着：开着时满码空码当场清空，缓冲攒不出用户名，数字没有改道的理由。
    pub(crate) fn email_literal_digits_allowed(&self) -> bool {
        let email_on = self.rt().config.input.email.enabled;
        if !email_on {
            return false;
        }
        if self.engine_mgr.current_engine_type() != Some(wind_engine::EngineType::CodeTable) {
            return false;
        }
        !self.engine_mgr.codetable_settings().clear_on_empty_max
    }

    /// 数字键进码表缓冲（邮箱用户名的一部分）。
    ///
    /// 码表里「缓冲非空、一条候选都没有」本是打错的死码；`clear_on_empty_max` 关着时它一直
    /// 留着不散——这正是 `@` 触发前的用户名（见 [`Self::email_literal_digits_allowed`]）。
    /// 此时数字键没有候选可选，按空码策略只会被吞掉（`keys.overflow.number_key` 默认 ignore），
    /// `zhangthe9@…` 里的 `9` 就没了。这里把它当字面文本插进缓冲，候选照旧为空
    /// （`buffer_has_literal_symbol` 认得数字），`@` 一到整串带进邮箱模式。
    ///
    /// 满码长以内有候选时不接管：那时数字是选词键 / 溢出策略的既有领域。缓冲超过满码长则例外
    /// ——这串本就不可能是编码（顶码没顶掉它、或方案关了顶码），前缀补全候选不值得让数字让位。
    ///
    /// Shift+数字是符号（`!@#`）、Ctrl/Alt 组合不是字符输入，一概不进。
    pub(crate) fn email_username_digit(
        &self,
        state: &mut State,
        data: &KeyEventData,
    ) -> Option<KeyAction> {
        if data.modifiers & (MOD_SHORTCUT | MOD_SHIFT) != 0
            || !(keymap::VK_0..=keymap::VK_9).contains(&data.key_code)
        {
            return None;
        }
        if state.input_buffer.is_empty() || !state.committed_text.is_empty() {
            return None;
        }
        let code_len = self.engine_mgr.active_full_code_length();
        let beyond_code = code_len > 0 && state.input_buffer.chars().count() > code_len;
        if !state.candidates.is_empty() && !beyond_code {
            return None;
        }
        if !Self::looks_like_email_user(&state.input_buffer) || !self.email_literal_digits_allowed()
        {
            return None;
        }
        // 通配组码不是字面文本：数字不能插进一个还在查词库的通配串。
        if self.wildcard_pattern_of(state).is_some() {
            return None;
        }
        let ch = (b'0' + (data.key_code - keymap::VK_0) as u8) as char;
        Some(self.accumulate_code_char(state, ch, ch))
    }
}
