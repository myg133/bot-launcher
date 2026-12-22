#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

//! Desktop pet companion for Pi Launcher.
//!
//! One process hosts the persistent default-bot pet window (`pi`) plus a
//! dynamic pet window for each custom bot woken by the default bot. State is
//! polled from platformd's `GET /api/pet/state`.

#[allow(dead_code)]
#[path = "../http.rs"]
mod http;
#[path = "../color.rs"]
mod color;

#[path = "pet/mod.rs"]
mod pet;

use pet::*;

fn main() {
    run_pet_app();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_pet_state_payload() {
        let value = json!({
            "defaultBot": {
                "botId": "pi",
                "name": "Pi",
                "color": "blue",
                "state": "thinking",
                "activeRuns": 2,
                "pendingApprovals": 0
            },
            "customBots": [{
                "botId": "bot_1",
                "name": "Helper",
                "color": "#ff8800",
                "state": "waiting_approval",
                "wokenBy": "pi",
                "source": "ask_bot",
                "title": "do work",
                "sessionId": "sess_1",
                "runId": "run_1",
                "pendingApprovals": 1,
                "updatedAt": "2026-12-20T00:00:00.000Z"
            }]
        });
        let snapshot = PetSnapshot::from_value(value);
        assert!(snapshot.online);
        let default_bot = snapshot.default_bot.expect("default bot");
        assert_eq!(default_bot.bot_id, "pi");
        assert_eq!(default_bot.active_runs, 2);
        assert_eq!(snapshot.custom_bots.len(), 1);
        let custom = &snapshot.custom_bots[0];
        assert_eq!(custom.name, "Helper");
        assert_eq!(custom.state, "waiting_approval");
        assert_eq!(custom.pending_approvals, 1);
        assert_eq!(custom.source.as_deref(), Some("ask_bot"));
    }

    #[test]
    fn maps_visual_states_and_colors() {
        assert_eq!(VisualState::from_raw("thinking"), VisualState::Running);
        assert_eq!(
            VisualState::from_raw("waiting_approval"),
            VisualState::Approval
        );
        assert_eq!(VisualState::from_raw("done"), VisualState::Done);
        assert_eq!(bot_color("blue"), 0x4c8dff);
        assert_eq!(bot_color("#ff8800"), 0xff8800);
        assert_eq!(bot_color("unknown"), 0x5b8ff9);
        assert!(badge_content(VisualState::Idle, 0).is_none());
        assert_eq!(
            badge_content(VisualState::Approval, 0).map(|item| item.0),
            Some("!".to_string())
        );
    }

    #[test]
    fn positions_stack_custom_pets_left_and_wrap() {
        let screen = (0.58, 0.0, 1280.0, 720.0);
        let default_pos = default_pet_position(screen);
        let first = custom_pet_position(screen, default_pos, 1);
        assert!(first.0 < default_pos.0);
        assert_eq!(first.1, default_pos.1);
        let wrapped = custom_pet_position(screen, default_pos, 20);
        assert!(wrapped.1 < default_pos.1);
    }

    #[test]
    fn action_messages_describe_current_state() {
        let mut info = PetInfo::default_bot();
        info.state = "idle".into();
        assert_eq!(action_message(&info, true), "待命中");
        info.state = "thinking".into();
        assert_eq!(action_message(&info, true), "正在思考…");
        info.state = "waiting_approval".into();
        assert_eq!(action_message(&info, true), "需要你批准一下");
        info.state = "done".into();
        assert_eq!(action_message(&info, true), "完成啦 ✓");
        info.state = "error".into();
        assert_eq!(action_message(&info, true), "出错了，点击查看");
        info.state = "offline".into();
        assert_eq!(action_message(&info, true), "暂时联系不上平台");

        let task = PetInfo {
            bot_id: "bot_1".into(),
            name: "Helper".into(),
            state: "running".into(),
            source: Some("task".into()),
            title: Some("生成周报".into()),
            ..Default::default()
        };
        assert_eq!(action_message(&task, false), "正在处理：生成周报");
        let mut approval = task.clone();
        approval.state = "waiting_approval".into();
        assert_eq!(action_message(&approval, false), "等待批准：生成周报");
        let mut done = task.clone();
        done.state = "done".into();
        assert_eq!(action_message(&done, false), "完成：生成周报");
        let ask = PetInfo {
            state: "thinking".into(),
            source: Some("ask_bot".into()),
            title: Some("来自 pi 的消息".into()),
            ..Default::default()
        };
        assert_eq!(action_message(&ask, false), "正在回复 pi 的消息…");
        let mut idle = PetInfo::default_bot();
        idle.state = "idle".into();
        assert!(bubble_message(&idle, true).is_none());
        idle.state = "offline".into();
        assert!(bubble_message(&idle, true).is_none());
        idle.state = "thinking".into();
        assert_eq!(
            bubble_message(&idle, true).as_deref(),
            Some("正在思考…")
        );
    }

    #[test]
    fn bot_identities_are_stable_and_distinct() {
        assert_eq!(bot_color("indigo"), 0x6366f1);
        assert_eq!(bot_color("teal"), 0x2dd4bf);
        assert_eq!(bot_color("amber"), 0xf59e0b);
        assert_eq!(bot_color("emerald"), 0x34d399);
        assert_eq!(bot_color("violet"), 0xa78bfa);
        assert_eq!(bot_color("slate"), 0x8a96a8);

        let default_identity = BotIdentity::for_bot("pi", "blue", true);
        assert_eq!(default_identity.body, 0x4c8dff);
        assert_eq!(default_identity.accent, CREST_RED);
        assert_eq!(default_identity.crest, CrestStyle::Flame);
        assert_eq!(default_identity.accessory, Accessory::None);
        assert_eq!(default_identity.tail, TailStyle::FluffyCluster);
        assert!(color_distance_sq(default_identity.body, default_identity.accent) >= 150.0 * 150.0);

        let coder = BotIdentity::for_bot("bot_coder", "indigo", false);
        assert_eq!(coder, BotIdentity::for_bot("bot_coder", "indigo", false));
        assert_ne!(coder.body, default_identity.body);
        assert_ne!(coder.accessory, Accessory::None);

        let blue_a = BotIdentity::for_bot("worker_alpha", "blue", false);
        let blue_b = BotIdentity::for_bot("worker_beta", "blue", false);
        assert_ne!(blue_a, blue_b);

        let mut profiles = std::collections::HashSet::new();
        let mut tail_styles = std::collections::HashSet::new();
        for index in 0..12 {
            let bot_id = format!("worker_{index}");
            let identity = BotIdentity::for_bot(&bot_id, "blue", false);
            assert_ne!(identity.accessory, Accessory::None);
            assert_ne!(identity.tail, TailStyle::FluffyCluster);
            assert!(color_distance_sq(identity.body, identity.accent) >= 150.0 * 150.0);
            profiles.insert((
                identity.crest as u8,
                identity.accessory as u8,
                identity.tail as u8,
                identity.accent,
            ));
            tail_styles.insert(identity.tail as u8);
        }
        assert!(profiles.len() >= 6, "expected varied bot profiles, got {profiles:?}");
        assert!(
            tail_styles.len() >= 3,
            "expected varied tail combinations, got {tail_styles:?}"
        );
    }

    #[test]
    fn motion_profiles_animate_each_state() {
        let (error_bob, error_shake, _, _) = motion_profile(VisualState::Error, 1);
        assert_eq!(error_bob, 0.0);
        assert_ne!(error_shake, 0.0);
        let (_, _, _, approval_ring) = motion_profile(VisualState::Approval, 1);
        assert_eq!(approval_ring, 1.0);
        let (done_rest, _, _, _) = motion_profile(VisualState::Done, 0);
        let (done_peak, _, _, _) = motion_profile(VisualState::Done, 2);
        assert!(done_peak < done_rest);
        let (running_a, _, sway_a, _) = motion_profile(VisualState::Running, 1);
        let (running_b, _, sway_b, _) = motion_profile(VisualState::Running, 2);
        assert_ne!((running_a, sway_a), (running_b, sway_b));

        let run_limb_a = limb_motion(VisualState::Running, 0);
        let run_limb_b = limb_motion(VisualState::Running, 1);
        assert_ne!(run_limb_a, run_limb_b);
        let approval_limb = limb_motion(VisualState::Approval, 0);
        assert!(approval_limb.wing_right_dy < approval_limb.wing_left_dy);
        let done_limb = limb_motion(VisualState::Done, 2);
        assert!(done_limb.wing_left_dy < 0.0);
        let idle_twitch = limb_motion(VisualState::Idle, 0);
        assert!(idle_twitch.wing_left_dy < 0.0);
        assert_eq!(idle_twitch.wing_right_dy, 0.0);
        let idle_right_twitch = limb_motion(VisualState::Idle, 6 * 4);
        assert_eq!(idle_right_twitch.wing_left_dy, 0.0);
        assert!(idle_right_twitch.wing_right_dy < 0.0);
        let idle_rest = limb_motion(VisualState::Idle, 8);
        assert_eq!(idle_rest.wing_left_dy, 0.0);
        assert_eq!(idle_rest.wing_right_dy, 0.0);
    }
}
