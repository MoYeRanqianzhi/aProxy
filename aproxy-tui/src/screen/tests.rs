use super::*;
use aproxy_ipc::i18n::Lang;
use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::{
    backend::TestBackend,
    style::{Color, Modifier},
};
use serde_json::json;

/// 单独指定运行标识和端口，以便在同一次会话里模拟端口复用、列表重排和计数归零。
fn status(id: &str, port: u16, requests: u64, retries: u64) -> InstanceStatus {
    serde_json::from_value(json!({
        "instance": {"instance_id":id, "pid":4321, "start":"1", "version":"0.2.1",
            "listen_addr":format!("127.0.0.1:{port}"), "started_at":1, "foreground":false,
            "config_path":format!("/data/profiles/{id}.toml"), "launch_reason":"start",
            "base_url":format!("https://{id}.test")},
        "state":"serving", "ops":[], "plugins":[{"name":"aproxy-tui"}],
        "behavior":{"delivery":"retry","disk_cache":true,"retry_rules":0,
            "keepalive":{"trigger":"accept","interval_secs":15}},
        "activity":{"last_request_at":1,"requests_total":requests,"retries_total":retries,
            "rescued_total":retries/2,"in_flight":2,"retrying":1,
            "last_error":{"code":"upstream_status","message":"","at":2},
            "buckets":{"width_secs":120,"requests":[2,44,19],"retries":[1,0,3],"failures":[1,0,3]}}
    }))
    .unwrap()
}

fn render(view: &Dashboard, lang: Lang, w: u16, h: u16) -> String {
    render_with_hits(view, lang, w, h, &mut HitMap::new())
}

fn render_with_hits(view: &Dashboard, lang: Lang, w: u16, h: u16, hits: &mut HitMap) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    let frame = terminal
        .draw(|f| dashboard::draw(f, view, lang, hits))
        .unwrap();
    // 包括空白、选中行及柱状图在内，任何反显或指定底色都会盖住终端背景。
    assert!(
        frame
            .buffer
            .content
            .iter()
            .all(|cell| cell.bg == Color::Reset && !cell.modifier.contains(Modifier::REVERSED))
    );
    for (i, (rect, _)) in hits.iter().enumerate() {
        assert_eq!(rect.intersection(frame.area), *rect);
        assert!(
            hits[..i].iter().all(|(other, _)| !rect.intersects(*other)),
            "{hits:?}"
        );
    }
    terminal.backend().to_string()
}

#[test]
fn control_sequences_cannot_move_the_cursor_or_wrap_wide_text() {
    assert_eq!(fit("\x1b[2J\n中x", 5), "[2J中");
    assert_eq!(fit("abc中", 4), "abc");
    let mut view = Dashboard::default();
    let mut s = status("中文配置", 50991, u64::MAX, 0);
    s.instance.base_url = format!("\x1b[2J\n{}", "测".repeat(90));
    s.behavior.delivery = "\x1b[1mtest".into();
    view.update(vec![s], Instant::now());
    let text = render(&view, Lang::Zh, 105, 30);
    assert!(!text.contains('\x1b'));
    assert!(text.contains("中文配置.toml"));
    assert!(text.contains("实例详情"));
    assert!(text.contains("18.4E"));
}

#[test]
fn rates_follow_elapsed_time_and_run_not_port_or_row() {
    let mut view = Dashboard::default();
    let now = Instant::now();
    view.update(vec![status("active", 50200, 800, 70)], now);
    assert!(view.runs[0].traffic.rates.is_empty());
    view.update(
        vec![status("active", 50200, 802, 73)],
        now + Duration::from_millis(40),
    );
    assert!(view.runs[0].traffic.rates.is_empty());
    view.update(
        vec![
            status("other", 50100, 3, 0),
            status("active", 50200, 805, 73),
        ],
        now + Duration::from_secs(2),
    );
    assert_eq!(view.selected, 1);
    assert_eq!(view.runs[1].traffic.rates[0], [2.5, 1.5]);
    assert!(view.runs[0].traffic.rates.is_empty());
    view.update(
        vec![status("replacement", 50200, 900, 90)],
        now + Duration::from_secs(3),
    );
    assert_eq!(view.selected, 0);
    assert!(view.runs[0].traffic.rates.is_empty());
    for i in 1..=60 {
        view.update(
            vec![status("replacement", 50200, 900 + i, 90)],
            now + Duration::from_secs(3 + i),
        );
    }
    assert_eq!(view.runs[0].traffic.rates.len(), SAMPLES);
    assert!(view.runs[0].traffic.rates.iter().all(|p| *p == [1.0, 0.0]));
    view.update(
        vec![status("replacement", 50200, 0, 0)],
        now + Duration::from_secs(64),
    );
    assert!(view.runs[0].traffic.rates.is_empty());
    view.update(vec![], now + Duration::from_secs(65));
    assert!(view.runs.is_empty());
}

#[test]
fn empty_loading_and_small_views_keep_the_exit_hint() {
    let mut view = Dashboard::default();
    assert!(render(&view, Lang::En, 80, 24).contains("Reading registered"));
    view.update(vec![], Instant::now());
    assert!(render(&view, Lang::Zh, 48, 14).contains("暂无已接入"));
    for (w, h) in [
        (1, 1),
        (30, 7),
        (36, 9),
        (46, 13),
        (56, 18),
        (77, 25),
        (78, 26),
        (130, 40),
    ] {
        for lang in [Lang::En, Lang::Zh] {
            let empty = render(&view, lang, w, h);
            assert!(empty.contains('q'));
        }
    }
}

#[test]
fn scrolling_and_resize_keep_the_selected_run_and_chart_in_sync() {
    let mut view = Dashboard::default();
    let now = Instant::now();
    for i in 0..=2 {
        let items = (0..20)
            .map(|p| status(&format!("node-{p}"), 50100 + p, i * 12, i * 3))
            .collect();
        view.update(items, now + Duration::from_secs(i));
    }
    view.selected = 19;
    for (w, h) in [
        (36, 9),
        (53, 15),
        (56, 18),
        (72, 22),
        (80, 24),
        (104, 30),
        (148, 42),
    ] {
        let text = render(&view, Lang::En, w, h);
        assert!(text.contains("▸ 50119"), "{text}");
        assert!(text.contains("Quit"));
        if h >= 15 {
            assert!(text.contains("Live rates · :50119"), "{text}");
            assert!(text.contains("12.0/s"));
        }
        if w >= 80 {
            assert!(text.contains("https://node-19.test"));
        }
    }
    view.history = true;
    let long = render(&view, Lang::En, 100, 28);
    assert!(long.contains("120s / bucket"));
    assert!(long.contains("Peak 44"));
    assert!(!long.contains("12.0/s"));
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

#[test]
fn click_uses_visible_row_and_current_layout_only() {
    let mut view = Dashboard::default();
    view.update(
        (0..20)
            .map(|i| status(&format!("node-{i}"), 50100 + i, 999_999, 0))
            .collect(),
        Instant::now(),
    );
    view.selected = 19;
    let mut hits = HitMap::new();
    let text = render_with_hits(&view, Lang::En, 100, 28, &mut hits);
    let down = MouseEventKind::Down(MouseButton::Left);
    let y = text
        .lines()
        .position(|line| line.contains("50118"))
        .unwrap() as u16;
    assert_eq!(action(mouse(down, 8, y), &hits), Some(Action::Select(18)));
    assert_eq!(action(mouse(down, 88, y), &hits), Some(Action::Select(18)));
    assert_eq!(action(mouse(down, 1, y), &hits), None);
    let chart_y = text
        .lines()
        .position(|line| line.contains("Live rates"))
        .unwrap() as u16;
    assert_eq!(
        action(mouse(down, 10, chart_y + 1), &hits),
        Some(Action::ToggleRange)
    );
    assert_eq!(action(mouse(down, 90, chart_y + 1), &hits), None);
    for kind in [
        MouseEventKind::Moved,
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Right),
    ] {
        assert_eq!(action(mouse(kind, 10, chart_y), &hits), None);
    }
    let small = render_with_hits(&view, Lang::En, 36, 9, &mut hits);
    assert!(small.contains("1000k"), "{small}");
    assert_eq!(action(mouse(down, 10, chart_y), &hits), None);
    assert!(!hits.iter().any(|(_, a)| a == &Action::ToggleRange));
    view.update(Vec::new(), Instant::now());
    render_with_hits(&view, Lang::Zh, 100, 28, &mut hits);
    assert_eq!(action(mouse(down, 8, y), &hits), None);
    assert_eq!(hits.len(), 2);
}

#[test]
fn footer_and_wheel_share_keyboard_actions_across_widths_and_languages() {
    let mut view = Dashboard::default();
    view.update(vec![status("first", 12345, 1, 0)], Instant::now());
    let mut hits = HitMap::new();
    let down = MouseEventKind::Down(MouseButton::Left);
    for lang in [Lang::En, Lang::Zh] {
        for w in [36, 47, 48, 61, 62, 80, 122] {
            let text = render_with_hits(&view, lang, w, 22, &mut hits);
            let footer = text.lines().last().unwrap();
            for (key, expected) in [
                ("[↑]", Action::Step(-1)),
                ("[↓]", Action::Step(1)),
                ("[Tab]", Action::ToggleRange),
                ("[r]", Action::Refresh),
                ("[q]", Action::Quit),
            ] {
                assert!(footer.contains(key), "{footer}");
                let (area, _) = hits
                    .iter()
                    .find(|(r, a)| r.y == 21 && *a == expected)
                    .unwrap();
                for x in area.x..area.right() {
                    assert_eq!(action(mouse(down, x, 21), &hits), Some(expected));
                }
            }
            assert_eq!(
                action(mouse(down, w - if w >= 78 { 3 } else { 2 }, 21), &hits),
                Some(Action::Quit)
            );
        }
    }
    for (wheel, key) in [
        (MouseEventKind::ScrollDown, KeyCode::Down),
        (MouseEventKind::ScrollUp, KeyCode::Up),
    ] {
        assert_eq!(
            action(mouse(wheel, 30, 10), &hits),
            action(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)), &hits)
        );
    }
}
