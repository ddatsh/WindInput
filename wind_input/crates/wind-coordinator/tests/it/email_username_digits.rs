//! 码表方案里打完整的自定义邮箱（`xxxxxxxxx9@x.com`）：数字键在「无候选的字面缓冲」里
//! 入缓冲，而不是被空码策略吞掉。
//!
//! 现场：五笔类码表 `max_code_length = 4`，用户名常超过四码。`schema.codetable.clear_on_empty_max`
//! 开着时满码空码当场清空，缓冲攒不出用户名；关着时字母一路累积（本文件的前提），但数字键会落进
//! `keys.overflow.number_key`（默认 ignore）被吃掉——`xxxxxxxxx9` 的 `9` 就是这么丢的。
//!
//! 自带临时方案与词库，不依赖 `build_dev/data`。词库里刻意没有 `zhan` 这类四码词条：本档只保证
//! 「死码」能攒字面文本，真码前缀照旧走顶码上屏（那是五笔的命脉，不是本功能能改的）。

use std::path::PathBuf;

use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{EVENT_KEY_DOWN, MOD_SHIFT};
use wind_keys::keymap;

struct TempRoot(PathBuf);
impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 临时码表方案：`a` / `b` 有词条，其余字母串一律空码。
fn make_schema(tag: &str) -> (PathBuf, PathBuf, TempRoot) {
    let root = std::env::temp_dir().join(format!("wind_email_digits_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let schemas = root.join("data/schemas");
    std::fs::create_dir_all(schemas.join("mailtbl")).unwrap();
    std::fs::write(
        schemas.join("mailtbl.schema.toml"),
        "[schema]\nid = \"mailtbl\"\nname = \"邮箱用户名测试码表\"\n\
         [engine]\ntype = \"codetable\"\n\
         [engine.codetable]\nmax_code_length = 4\n\
         [[dictionaries]]\nid = \"main\"\npath = \"mailtbl/mailtbl.dict.yaml\"\ndefault = true\n",
    )
    .unwrap();
    std::fs::write(
        schemas.join("mailtbl/mailtbl.dict.yaml"),
        // `zhangthex` 是超码长的词条：打 `zhangthe` 时它是前缀候选（有候选），再从 `9` 起就不是了。
        "---\nname: mailtbl\nversion: \"1\"\n...\n阿\ta\n波\tb\n长用户名\tzhangthex\n",
    )
    .unwrap();
    let ov = root.join("overrides");
    std::fs::create_dir_all(&ov).unwrap();
    (root.join("data"), ov, TempRoot(root))
}

/// `clear_on_empty_max` 与邮箱开关由调用方调；其余取默认。
fn coord_with(
    tag: &str,
    clear_on_empty_max: bool,
    email: bool,
) -> (std::sync::Arc<Coordinator>, TempRoot) {
    let (data, ov, guard) = make_schema(tag);
    let mut c = Config::default();
    c.schema.available = vec!["mailtbl".into()];
    c.schema.active = "mailtbl".into();
    c.input.default.chinese_mode = true;
    c.input.email.enabled = email;
    c.schema.codetable.clear_on_empty_max = clear_on_empty_max;
    (
        Coordinator::new_headless_with_override(c, Some(&data), Some(ov)),
        guard,
    )
}

fn key(vk: u32, modifiers: u32) -> KeyEventData {
    KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

/// 字母与数字的 VK 恰为大写 ASCII；`.` 走 VK_PERIOD，`@` 是 Shift+2，`\r` / `\u{8}` 就是
/// VK_RETURN / VK_BACK。
fn press(coord: &Coordinator, text: &str) -> KeyAction {
    let mut last = KeyAction::Consumed;
    for c in text.chars() {
        let (vk, mods) = match c {
            '.' => (keymap::VK_PERIOD, 0),
            '@' => (keymap::VK_0 + 2, MOD_SHIFT),
            '\r' => (keymap::VK_RETURN, 0),
            '\u{8}' => (keymap::VK_BACK, 0),
            _ => (u32::from(c.to_ascii_uppercase()), 0),
        };
        last = coord.handle_key_event(&key(vk, mods));
    }
    last
}

fn composition(action: &KeyAction) -> Option<String> {
    match action {
        KeyAction::UpdateComposition { text, .. } => Some(text.clone()),
        _ => None,
    }
}

fn committed(action: &KeyAction) -> Option<String> {
    match action {
        KeyAction::InsertText { text, .. } => Some(text.clone()),
        _ => None,
    }
}

/// 钉住本需求本身：`clear_on_empty_max` 关着时，用户名里的数字跟着缓冲走完整个地址。
#[test]
fn custom_email_with_digits_in_the_username_commits_whole() {
    let (c, _g) = coord_with("whole", false, true);
    let act = press(&c, "zhangthe");
    assert_eq!(composition(&act).as_deref(), Some("zhangthe"));
    // 这一键就是回归点：空码 + 无候选时数字本来被 `keys.overflow.number_key` 吞掉。
    let act = press(&c, "9");
    assert_eq!(
        composition(&act).as_deref(),
        Some("zhangthe9"),
        "无候选的字面缓冲里数字该入缓冲，实际 {act:?}"
    );

    let act = press(&c, "@");
    assert_eq!(
        composition(&act).as_deref(),
        Some("zhangthe9@"),
        "`@` 要把带数字的整个用户名带进邮箱模式，实际 {act:?}"
    );
    assert_eq!(c.debug_active_mode(), Some("email"));

    press(&c, "gmail.com");
    let act = press(&c, "\r");
    assert_eq!(
        committed(&act).as_deref(),
        Some("zhangthe9@gmail.com"),
        "回车恒上屏原文，实际 {act:?}"
    );
    assert_eq!(c.debug_active_mode(), None, "上屏后应退出邮箱模式");
}

/// 对照①：邮箱模式关着 ⇒ 数字仍按空码策略吞键，一位都不进缓冲。
#[test]
fn digit_stays_swallowed_when_email_is_off() {
    let (c, _g) = coord_with("off", false, false);
    press(&c, "zzthe");
    let act = press(&c, "9");
    assert!(
        matches!(act, KeyAction::Consumed),
        "邮箱关着时行为必须与加这个功能之前逐字相同，实际 {act:?}"
    );
    let act = press(&c, "\r");
    assert_eq!(
        committed(&act).as_deref(),
        Some("zzthe"),
        "缓冲里不该有那个数字，实际 {act:?}"
    );
}

/// 对照②：`clear_on_empty_max` 开着 ⇒ 缓冲本来就不攒用户名，数字不改道。
#[test]
fn digit_stays_swallowed_when_clear_on_empty_max_is_on() {
    let (c, _g) = coord_with("clear", true, true);
    press(&c, "zz");
    let act = press(&c, "9");
    assert!(
        matches!(act, KeyAction::Consumed),
        "开清空时数字照旧走空码策略，实际 {act:?}"
    );
}

/// 对照③：有候选时数字仍是选词键，不能插进编码。
#[test]
fn digit_still_selects_when_candidates_exist() {
    let (c, _g) = coord_with("select", false, true);
    let act = press(&c, "a");
    assert!(
        matches!(&act, KeyAction::UpdateComposition { text, .. } if text == "a"),
        "前置：`a` 是活码，实际 {act:?}"
    );
    let act = press(&c, "1");
    assert_eq!(
        committed(&act).as_deref(),
        Some("阿"),
        "有候选时数字键照常选词，实际 {act:?}"
    );
}

/// 退到夺取边界再退格应退回带数字的字面缓冲（`Rewind` 快照就是它）。
#[test]
fn rewind_keeps_the_digit_in_the_buffer() {
    let (c, _g) = coord_with("rewind", false, true);
    press(&c, "zz9");
    press(&c, "@");
    assert_eq!(c.debug_active_mode(), Some("email"));
    // 退掉 `@` 后的一次退格：回退到正常流，缓冲仍是 `zz9`。
    let act = press(&c, "\u{8}");
    assert_eq!(
        composition(&act).as_deref(),
        Some("zz9"),
        "回退应把带数字的整串放回码表缓冲，实际 {act:?}"
    );
    assert_eq!(c.debug_active_mode(), None);
}
