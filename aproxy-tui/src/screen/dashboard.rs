//! 实例列表只占可见行数，剩下的空间给选中实例的趋势和详情。表格、图例和概览
//! 使用同一套颜色：青色为请求、琥珀色为重试、薄荷绿为挽救；数值和状态不靠颜色辨认。
use super::{Action, Dashboard, HitMap, Run, fit, port_of};
use aproxy_ipc::{i18n::Lang, wire::InstanceState};
use ratatui::{
    Frame,
    layout::{
        Constraint::{Fill, Length},
        Layout, Margin, Rect,
    },
    style::{
        Color::{self, Rgb},
        Style, Stylize,
    },
    text::{Line, Span},
    widgets::{Block, BorderType, Padding},
};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use unicode_width::UnicodeWidthStr;

// 仅给前景着色，面板、选中行和按键都保留终端的默认背景及其透明度。
const TEXT: Color = Color::Reset;
const EDGE: Color = Rgb(91, 111, 144);
const MUTED: Color = Rgb(148, 166, 194);
const IRIS: Color = Rgb(188, 169, 255);
const AQUA: Color = Rgb(95, 218, 247);
const GOLD: Color = Rgb(255, 191, 103);
const MINT: Color = Rgb(93, 225, 178);
const ROSE: Color = Rgb(255, 143, 158);

fn tr(lang: Lang, en: &'static str, zh: &'static str) -> &'static str {
    match lang {
        Lang::En => en,
        Lang::Zh => zh,
    }
}

/// 右侧保留操作提示或数值；缩窄时只裁左侧，绝不让两个标签覆盖彼此。
fn pair(f: &mut Frame, row: Rect, left: Line, right: Line) {
    let w = right.width().min(row.width as usize) as u16;
    f.render_widget(
        left,
        Rect {
            width: row.width.saturating_sub(w),
            ..row
        },
    );
    f.render_widget(
        right,
        Rect {
            x: row.right() - w,
            width: w,
            ..row
        },
    );
}

fn panel(f: &mut Frame, area: Rect, title: &str, note: &str) -> Rect {
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(EDGE)
        .padding(Padding::horizontal(1))
        .title_top(Span::raw(format!(" {title} ")).fg(TEXT).bold());
    if !note.is_empty() && title.width() + note.width() + 7 <= area.width as usize {
        block = block.title_top(Line::from(format!(" {note} ")).fg(IRIS).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

/// 按钮整段可点，包含快捷键和说明。窄窗先省略方向与时段的说明，保留每个操作，
/// 退出固定在右端。用实际显示列数确定边界，中文和英文不共用硬编码的点击位置。
fn controls(
    f: &mut Frame,
    row: Rect,
    lang: Lang,
    has_runs: bool,
    has_plot: bool,
    hits: &mut HitMap,
) {
    let full = row.width >= 60;
    let mut x = row.x;
    let mut button = |key: &'static str, label: &'static str, action: Action| {
        let mut line = Line::from(format!("[{key}]")).fg(IRIS).bold();
        if !label.is_empty() {
            line.push_span(format!(" {label}").fg(TEXT).not_bold());
        }
        let width = line.width() as u16;
        let start = if action == Action::Quit {
            row.right() - width
        } else {
            x
        };
        let area = Rect::new(start, row.y, width, 1);
        f.render_widget(line, area);
        hits.push((area, action));
        x = area.right().saturating_add(if full { 2 } else { 1 });
        area
    };
    if has_runs {
        button(
            "↑",
            if full {
                tr(lang, "Prev", "上一项")
            } else {
                ""
            },
            Action::Step(-1),
        );
        button(
            "↓",
            if full {
                tr(lang, "Next", "下一项")
            } else {
                ""
            },
            Action::Step(1),
        );
    }
    if has_plot {
        let range = if row.width >= 46 {
            tr(lang, "Time range", "切换时段")
        } else {
            ""
        };
        button("Tab", range, Action::ToggleRange);
    }
    let refresh = button("r", tr(lang, "Refresh", "刷新"), Action::Refresh);
    let quit = button("q", tr(lang, "Quit", "退出"), Action::Quit);
    if has_runs {
        let hint = if has_plot {
            tr(
                lang,
                "Click a row or scroll · Click chart to switch",
                "点击行或滚轮选择 · 点击图表切换时段",
            )
        } else {
            tr(lang, "Click a row or scroll", "点击行或滚轮选择")
        };
        let left = refresh.right();
        let width = quit.x.saturating_sub(left);
        if hint.width() + 4 <= width as usize {
            f.render_widget(
                Line::from(hint).fg(MUTED).centered(),
                Rect::new(left, row.y, width, 1),
            );
        }
    }
}

pub(super) fn draw(f: &mut Frame, view: &Dashboard, lang: Lang, hits: &mut HitMap) {
    hits.clear();
    let area = f.area();
    if area.width < 36 || area.height < 9 {
        let quit = tr(lang, "q quit", "q 退出");
        hits.push((
            Rect::new(
                area.x,
                area.y,
                area.width.min(quit.width() as u16),
                area.height.min(1),
            ),
            Action::Quit,
        ));
        f.render_widget(
            Line::from(format!(
                "{quit}  /  {} 36 x 9",
                tr(lang, "resize to", "请放大至")
            ))
            .fg(IRIS),
            area,
        );
        return;
    }
    let wide = area.width >= 78;
    let roomy = area.height >= 26;
    let margin = if wide { 2 } else { 1 };
    let area = area.inner(Margin::new(margin, u16::from(roomy)));
    let [header, body, footer] = Layout::vertical([Length(1), Fill(1), Length(1)]).areas(area);
    let total = view.runs.len();
    let mut brand = Line::from(vec!["▂▄▆ aProxy".fg(IRIS).bold()]);
    if area.width >= 48 {
        brand.push_span(tr(lang, "  Traffic monitor", "  实例监控").bold());
    }
    let mut indicator = Line::from(vec![if !view.loaded {
        tr(lang, "Connecting", "连接中").fg(MUTED)
    } else {
        format!("● {total} {}", tr(lang, "live", "个在线")).fg(if total > 0 { MINT } else { MUTED })
    }]);
    if wide {
        indicator.push_span(tr(lang, "   │   Refresh  1s", "   │   自动刷新  1s").fg(MUTED));
    }
    pair(f, header, brand, indicator);

    let Some(run) = view.runs.get(view.selected) else {
        controls(f, footer, lang, false, false, hits);
        let center = body.centered(Length(64), Length(7));
        let inner = panel(f, center, tr(lang, "Instances", "实例"), "");
        let mut rows = inner.rows().skip(1);
        let title = if view.loaded {
            tr(lang, "No enrolled instances online", "暂无已接入的在线实例")
        } else {
            tr(
                lang,
                "Reading registered instances…",
                "正在读取已登记的实例…",
            )
        };
        f.render_widget(
            Line::from(title).centered().bold().fg(IRIS),
            rows.next().unwrap(),
        );
        if view.loaded {
            for label in [
                tr(
                    lang,
                    "Add aproxy-tui to [[plugin]]",
                    "在 [[plugin]] 中启用 aproxy-tui",
                ),
                tr(lang, "then start the instance.", "然后启动对应实例。"),
            ] {
                f.render_widget(Line::from(label).centered().fg(MUTED), rows.next().unwrap());
            }
        }
        return;
    };

    // 小窗口先收起汇总和间距，不让列表把图表挤到只剩下边框。
    let metrics = if body.height >= 16 && area.width >= 54 {
        4
    } else {
        0
    };
    let gap = u16::from(roomy);
    let remaining = body.height - metrics - gap;
    let capacity = if remaining >= 11 {
        (remaining / 2).max(6).min(remaining - 7)
    } else {
        remaining
    };
    let table = (total.min(u16::MAX as usize) as u16)
        .saturating_add(3)
        .min(capacity);
    let [summary, list, _, lower] =
        Layout::vertical([Length(metrics), Length(table), Length(gap), Fill(1)]).areas(body);
    if metrics > 0 {
        overview(f, summary.inner(Margin::new(0, 1)), view, lang);
    }
    instances(f, list, view, lang, hits);
    controls(f, footer, lang, true, lower.height >= 7, hits);
    if lower.height < 7 {
        f.render_widget(
            Line::from(fit(&run.status.instance.base_url, lower.width as usize)).fg(AQUA),
            lower,
        );
        return;
    }
    let [plot, info] = if wide {
        Layout::horizontal([Fill(1), Length((lower.width / 5 * 2).max(34))])
            .spacing(1)
            .areas(lower)
    } else {
        let facts = if lower.height >= 11 {
            (lower.height - 7).min(8)
        } else {
            0
        };
        Layout::vertical([Fill(1), Length(facts)]).areas(lower)
    };
    plots(f, plot, run, view.history, lang);
    hits.push((plot, Action::ToggleRange));
    if info.height > 0 {
        details(f, info, run, lang);
    }
}

/// 表格里的大数不能直接裁掉低位。尽量展示精确值，放不下再用带单位的近似值。
fn count(n: u64, width: u16) -> String {
    let digits = n.to_string();
    if digits.len() <= width as usize {
        return digits;
    }
    let power = (digits.len() - 1) / 3;
    let scale = n as f64 / 1000_f64.powi(power as i32);
    let unit = ["", "k", "M", "B", "T", "P", "E"][power];
    let short = format!("{scale:.1}{unit}");
    if short.len() > width as usize {
        format!("{scale:.0}{unit}")
    } else {
        short
    }
}

fn overview(f: &mut Frame, area: Rect, view: &Dashboard, lang: Lang) {
    let mut totals = [0_u64; 5];
    for run in &view.runs {
        let a = &run.status.activity;
        let values = [
            a.requests_total,
            a.retries_total,
            a.rescued_total,
            a.in_flight,
            a.retrying,
        ];
        for (total, value) in totals.iter_mut().zip(values) {
            *total = total.saturating_add(value);
        }
    }
    let labels = [
        (tr(lang, "Requests", "请求总数"), AQUA),
        (tr(lang, "Retries", "重试次数"), GOLD),
        (tr(lang, "Rescued", "已挽救"), MINT),
        (tr(lang, "Active", "处理中"), IRIS),
        (tr(lang, "Retrying", "重试中"), ROSE),
    ];
    let cards: [Rect; 5] = Layout::horizontal([Fill(1); 5]).spacing(1).areas(area);
    for ((rect, (label, color)), n) in cards.into_iter().zip(labels).zip(totals) {
        let rail = "▎ ".fg(color);
        let lines = [
            Line::from(vec![rail.clone(), label.fg(MUTED)]),
            Line::from(vec![rail, count(n, rect.width - 2).fg(color).bold()]),
        ];
        for (line, row) in lines.into_iter().zip(rect.rows()) {
            f.render_widget(line, row);
        }
    }
}

fn status(state: InstanceState, lang: Lang) -> (&'static str, Color) {
    match state {
        InstanceState::Starting => (tr(lang, "Starting", "启动中"), GOLD),
        InstanceState::Serving => (tr(lang, "Serving", "服务中"), MINT),
        InstanceState::SwapPrepared => (tr(lang, "Upgrading", "待升级"), IRIS),
        InstanceState::Stopping => (tr(lang, "Stopping", "停止中"), ROSE),
        InstanceState::Unknown => (tr(lang, "Unknown", "未知"), MUTED),
    }
}

fn instances(f: &mut Frame, area: Rect, view: &Dashboard, lang: Lang, hits: &mut HitMap) {
    let note = format!("{} / {}", view.selected + 1, view.runs.len());
    let inner = panel(f, area, tr(lang, "Instances", "在线实例"), &note);
    // 固定数字列右对齐，配置名和上游分享剩余宽度；很窄时逐级收起次要列。
    let mut columns = vec![
        (tr(lang, "Port", "端口"), Length(7)),
        (tr(lang, "Config", "配置"), Fill(2)),
        (tr(lang, "State", "状态"), Length(11)),
    ];
    let upstream = inner.width >= 99;
    if upstream {
        columns.push((tr(lang, "Upstream", "上游"), Fill(3)));
    }
    let first_number = columns.len();
    let numeric = [
        (
            if inner.width < 42 {
                tr(lang, "Req", "请求")
            } else {
                tr(lang, "Requests", "请求")
            },
            if inner.width < 42 { 5 } else { 9 },
            0,
            AQUA,
        ),
        (tr(lang, "Retries", "重试"), 8, 46, GOLD),
        (tr(lang, "Rescued", "挽救"), 8, 55, MINT),
        (tr(lang, "Active", "处理中"), 7, 65, IRIS),
        (tr(lang, "Retrying", "重试中"), 8, 75, ROSE),
    ];
    for &(label, width, min, _) in &numeric {
        if inner.width >= min {
            columns.push((label, Length(width)));
        }
    }
    let mut rows = inner.rows();
    let header = rows.next().unwrap();
    let cells = Layout::horizontal(columns.iter().map(|&(_, c)| c))
        .spacing(1)
        .split(header);
    for (i, ((name, _), cell)) in columns.iter().zip(cells.iter()).enumerate() {
        let mut line = Line::from(*name).fg(MUTED);
        if i == 0 {
            line.spans.insert(0, "  ".into());
        }
        if i >= first_number {
            line = line.right_aligned();
        }
        f.render_widget(line, *cell);
    }
    let visible = (inner.height - 1) as usize;
    let offset = view
        .selected
        .saturating_sub(visible / 2)
        .min(view.runs.len().saturating_sub(visible));
    for (row, (i, run)) in rows.zip(view.runs.iter().enumerate().skip(offset)) {
        hits.push((row, Action::Select(i)));
        let s = &run.status;
        let a = &s.activity;
        let selected = i == view.selected;
        if selected {
            f.buffer_mut().set_style(row, Style::new().bold());
        }
        let cell = |index: usize| Rect {
            y: row.y,
            ..cells[index]
        };
        let marker = if selected { "▸ " } else { "  " };
        let port = format!("{marker}{}", port_of(&s.instance.listen_addr));
        f.render_widget(
            Line::from(port)
                .fg(if selected { IRIS } else { TEXT })
                .bold(),
            cell(0),
        );
        let name = s
            .instance
            .config_path
            .as_deref()
            .and_then(|p| Path::new(p).file_stem()?.to_str())
            .unwrap_or(tr(lang, "Defaults", "默认"));
        let name = Line::from(fit(name, cell(1).width as usize));
        f.render_widget(if selected { name.fg(IRIS) } else { name }, cell(1));
        let (state, color) = status(s.state, lang);
        f.render_widget(Line::from(format!("● {state}")).fg(color), cell(2));
        if upstream {
            // 表内优先展示能区分实例的主机及路径，详情保留带协议的地址。
            let url = &s.instance.base_url;
            let width = cell(3).width as usize;
            let addr = if url.width() > width {
                url.strip_prefix("https://")
                    .or_else(|| url.strip_prefix("http://"))
                    .unwrap_or(url)
            } else {
                url
            };
            f.render_widget(Line::from(fit(addr, width)).fg(MUTED), cell(3));
        }
        let values = [
            a.requests_total,
            a.retries_total,
            a.rescued_total,
            a.in_flight,
            a.retrying,
        ];
        for (i, &value) in values.iter().take(cells.len() - first_number).enumerate() {
            let dest = cell(first_number + i);
            let color = if value == 0 { MUTED } else { numeric[i].3 };
            f.render_widget(
                Line::from(count(value, dest.width))
                    .right_aligned()
                    .fg(color),
                dest,
            );
        }
    }
}

/// 实时图展示相邻采样间的平均速率；历史图直接展示实例的原始时间桶，最后一桶尚未结束。
/// 两条曲线独立缩放并标出峰值，少量重试不被大量请求淹没。
fn plots(f: &mut Frame, area: Rect, run: &Run, history: bool, lang: Lang) {
    let port = port_of(&run.status.instance.listen_addr);
    let buckets = &run.status.activity.buckets;
    let (title, note) = if history {
        (
            tr(lang, "History", "历史计数"),
            format!("{}s / {}", buckets.width_secs, tr(lang, "bucket", "格")),
        )
    } else {
        (
            tr(lang, "Live rates", "实时速率"),
            format!(
                "{} {}",
                run.traffic.rates.len(),
                tr(lang, "samples", "次采样")
            ),
        )
    };
    let inner = panel(f, area, &format!("{title} · :{port}"), &note);
    let [requests, retries] = Layout::vertical([Fill(1); 2]).spacing(1).areas(inner);
    for (i, (rect, label, color, counts)) in [
        (
            requests,
            tr(lang, "Requests", "请求"),
            AQUA,
            &buckets.requests,
        ),
        (retries, tr(lang, "Retries", "重试"), GOLD, &buckets.retries),
    ]
    .into_iter()
    .enumerate()
    {
        let values: Vec<f64> = if history {
            counts.iter().map(|v| *v as f64).collect()
        } else {
            run.traffic.rates.iter().map(|point| point[i]).collect()
        };
        let chart = Rect::new(rect.x, rect.y + 1, rect.width, rect.height - 1);
        let Some(latest) = values.last() else {
            let message = if history {
                tr(lang, "No history", "暂无历史数据")
            } else {
                tr(lang, "Collecting samples…", "正在采样…")
            };
            pair(
                f,
                rect,
                Line::from(label).fg(color).bold(),
                Line::from(message).fg(MUTED),
            );
            continue;
        };
        let peak = values.iter().copied().fold(0.0, f64::max);
        let display = |n: f64| {
            if history {
                format!("{n:.0}")
            } else if n > 0.0 && n < 0.05 {
                "<0.1/s".into()
            } else {
                format!("{n:.1}/s")
            }
        };
        let current = Line::from(vec![
            label.fg(color).bold(),
            Span::raw(format!("  {}", display(*latest))).bold(),
        ]);
        let high = Line::from(format!("{} {}", tr(lang, "Peak", "峰值"), display(peak))).fg(MUTED);
        pair(f, rect, current, high);
        bars(f, chart, &values, peak, color);
    }
}

/// 每个柱位对应一个实际观测区间，最新在右。初次打开时留空未观测的区域，零值只画
/// 基线；不对缺失样本插值。柱宽随窗口和样本数调整，以八分之一字符为高度单位。
fn bars(f: &mut Frame, area: Rect, values: &[f64], peak: f64, color: Color) {
    let width = area.width as usize;
    let values = &values[values.len().saturating_sub(width)..];
    let slots = values.len().max(12);
    let buf = f.buffer_mut();
    for row in area.rows() {
        for x in (row.x..row.right()).step_by(4) {
            buf[(x, row.y)].set_char('·').set_fg(EDGE);
        }
    }
    for (i, &n) in values.iter().enumerate() {
        let slot = slots - values.len() + i;
        let left = area.x + (slot * width / slots) as u16;
        let right = area.x + ((slot + 1) * width / slots) as u16;
        let columns = (right - left)
            .saturating_sub(u16::from(right - left >= 3))
            .min(4);
        let units = if n > 0.0 {
            (n / peak * f64::from(area.height) * 8.0).round().max(1.0) as u32
        } else {
            0
        };
        for row in 0..area.height {
            let h = units.saturating_sub(u32::from(row) * 8).min(8) as usize;
            if h == 0 && row > 0 {
                break;
            }
            let symbol = ['─', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][h];
            let ink = if h == 0 {
                EDGE
            } else if units > (u32::from(row) + 1) * 8 {
                if color == AQUA {
                    Rgb(40, 141, 185)
                } else {
                    Rgb(196, 117, 63)
                }
            } else {
                color
            };
            for x in right - columns..right {
                buf[(x, area.bottom() - 1 - row)]
                    .set_char(symbol)
                    .set_fg(ink);
            }
        }
    }
}

fn duration(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// 路径太长时从左边裁，优先保留文件名。状态中的 URL 已由宿主脱敏，不再尝试
/// 解析配置、日志或请求体；低矮窗口依次保留上游、最近错误与进程身份。
fn details(f: &mut Frame, area: Rect, run: &Run, lang: Lang) {
    let s = &run.status;
    let inst = &s.instance;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let age = |at| duration(now.saturating_sub(at) / 1000);
    let inner = panel(
        f,
        area,
        tr(lang, "Run details", "实例详情"),
        &format!("PID {}", inst.pid),
    );
    let mut rows = inner.rows();
    let (state, ink) = status(s.state, lang);
    pair(
        f,
        rows.next().unwrap(),
        Line::from(fit(&inst.listen_addr, inner.width as usize)).bold(),
        Line::from(format!("● {state}")).fg(ink),
    );
    let upstream = fit(&inst.base_url, inner.width as usize);
    f.render_widget(Line::from(upstream).fg(AQUA), rows.next().unwrap());
    let path = fit(
        inst.config_path
            .as_deref()
            .unwrap_or(tr(lang, "Defaults", "默认")),
        usize::MAX,
    );
    let mut fields = vec![
        (tr(lang, "Config", "配置"), path, TEXT),
        (tr(lang, "Uptime", "运行时长"), age(inst.started_at), TEXT),
        (
            tr(lang, "Delivery", "投递模式"),
            fit(&s.behavior.delivery, 24),
            TEXT,
        ),
        (
            tr(lang, "Started by", "启动来源"),
            fit(&inst.launch_reason, 24),
            TEXT,
        ),
        (
            tr(lang, "Formats / plugins", "格式程序 / 插件"),
            format!("{} / {}", s.formats.len(), s.plugins.len()),
            TEXT,
        ),
        (
            tr(lang, "Keepalive", "心跳间隔"),
            format!("{}s", s.behavior.keepalive.interval_secs),
            TEXT,
        ),
    ];
    let last = s.activity.last_error.as_ref();
    let error = last.map_or_else(
        || tr(lang, "None", "无").to_owned(),
        |e| fit(&e.code, inner.width as usize),
    );
    let spacious = inner.height >= 11;
    fields.truncate(usize::from(
        inner
            .height
            .saturating_sub(3 + if spacious { 2 } else { 0 }),
    ));
    if spacious {
        rows.next();
    }
    if inner.height >= 13
        && let Some(e) = last
    {
        fields.push((tr(lang, "Error age", "距上次错误"), age(e.at), MUTED));
    }
    let mut facts: Vec<_> = rows.collect();
    if let Some(row) = facts.pop() {
        pair(
            f,
            row,
            Line::from(tr(lang, "Last error", "最近错误")).fg(MUTED),
            Line::from(error).fg(if last.is_some() { ROSE } else { MINT }),
        );
    }
    for (row, (label, mut value, ink)) in facts.into_iter().zip(fields) {
        let limit = (inner.width as usize).saturating_sub(label.width() + 1);
        if value.width() > limit {
            let tail = fit(
                &value.chars().rev().collect::<String>(),
                limit.saturating_sub(1),
            );
            value = format!("…{}", tail.chars().rev().collect::<String>());
        }
        pair(
            f,
            row,
            Line::from(label).fg(MUTED),
            Line::from(value).fg(ink),
        );
    }
}
