//! 候选窗的「五笔盲打」档（`ui.candidate.hide_window_wubi`）：编码未满时不弹候选窗、不在应用里
//! 显示编码；满码唯一时直接上屏。
//!
//! 它是已有 `ui.candidate.hide_window`（整段输入都藏）的增强档：那个是整段输入都不显示，这个按
//! 码长逐键判断，且只认**纯码表且满码长恰为 4** 的方案（五笔类）——拼音 / 双拼没有「满码」，
//! 混输的拼音没有定长，笔画方案满码长 64（藏到第 63 码等于废掉它）。覆盖层模式（临拼 / 快符 /
//! 菜单 / 加词）各有自己的显示与上屏路径，一律不参与。
//!
//! 落地只有三处：`notify_ui_update` 在未满码时隐藏候选窗、按键出口把组合串换成占位符
//! （`preedit_uses_placeholder`）让编码也不显示、`accumulate_code_char` 在满码唯一时代选首条。
//! 满码那一下与按空格同路（`commit_highlighted`），词频、联想、造词副作用才不会分叉。

use wind_bridge::handler::KeyAction;
use wind_engine::engine::EngineType;

use crate::coordinator::{Coordinator, State};

/// 盲打只在这个满码长上成立：定长四码（五笔类）。别的码长各有各的显示预期，不套。
const BLIND_FULL_CODE_LEN: usize = 4;

impl Coordinator {
    /// 盲打开关与方案形态同时成立：开关打开、纯码表、满码 4。
    ///
    /// 逐键被 `notify_ui_update` 与按键出口调用，先读最便宜的配置位再付形判定。
    pub(crate) fn blind_typing_on(&self) -> bool {
        self.rt().config.ui.candidate.hide_window_wubi
            && self.engine_mgr.current_engine_type() == Some(EngineType::CodeTable)
            && self.engine_mgr.active_full_code_length() == BLIND_FULL_CODE_LEN
    }

    /// 此刻处于「未满码盲打」：主输入路上编码长 1..=3，候选窗与编码都要藏起来。
    ///
    /// 覆盖层（`state.active`）、右键菜单、加词对话框开着时不藏：那几处另有窗，藏主窗会把
    /// 它们一起收掉。
    pub(crate) fn blind_partial(&self, state: &State) -> bool {
        if state.active.is_some() || state.menu_open || state.add_word_active {
            return false;
        }
        let n = state.input_buffer.chars().count();
        n > 0 && n < BLIND_FULL_CODE_LEN && self.blind_typing_on()
    }

    /// 此刻「满码且无重码」：该直接上屏，不弹候选窗。
    ///
    /// 与 `auto_commit_at_full` 是同一种手感，但判据不同源：那个在引擎里按 `code == input`
    /// 筛精确唯一，这里按显示候选取唯一条（含短语、含命令），因为盲打时用户没有机会按键
    /// 选第二条，必须选的就是按空格会选的那条。
    pub(crate) fn blind_sole_at_full(&self, state: &State) -> bool {
        if state.active.is_some() || state.menu_open || state.add_word_active {
            return false;
        }
        let n = state.input_buffer.chars().count();
        if n != BLIND_FULL_CODE_LEN || !self.blind_typing_on() {
            return false;
        }
        // 通配组码不是「这个码的唯一候选」，不替用户决定。
        if self.wildcard_pattern_of(state).is_some() {
            return false;
        }
        let Some(c) = crate::handle_candidate::sole_non_emoji(&state.candidates) else {
            return false;
        };
        // 前缀补全候选（编码比输入长）不自动上屏：用户还能接着打。
        if c.is_prefix {
            return false;
        }
        // 与满码自动上屏同口径：用户让 emoji 追加候选拦住自动上屏时就一并否决。
        if self.emoji_vetoes_auto_commit(&state.candidates) {
            return false;
        }
        // 还能续打成更长的短语码时不替它上屏：盲打看不见窗，用户没法知道「这 4 码后面还有」。
        // 只问「更长」不问「精确命中」：唯一候选恰是这条短语时该照常上屏。
        !self.phrase_has_longer_code(state, &state.input_buffer)
    }

    /// 盲打满码唯一时替用户选首条（与空格同一上屏路：词频、联想、造词副作用一致）；
    /// 其余情况 `None`，照常刷新显示。
    pub(crate) fn blind_commit_sole_at_full(&self, state: &mut State) -> Option<KeyAction> {
        self.blind_sole_at_full(state)
            .then(|| self.commit_highlighted(state))
            .flatten()
    }
}

#[cfg(test)]
#[path = "blind_typing_tests.rs"]
mod tests;
